use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub key_path: String,
}

impl Profile {
    pub fn endpoint(&self) -> String {
        format!("[{}]:{}", self.host.to_ascii_lowercase(), self.port)
    }
    pub fn id(&self) -> String {
        format!("{}@{}", self.user, self.endpoint())
    }
    pub fn validate(&self) -> Result<()> {
        Self::validate_account(&self.user, &self.host, self.port)?;
        ensure!(
            self.name.len() <= 256 && self.key_path.len() <= 4096,
            "名称或路径过长"
        );
        Ok(())
    }
    fn validate_account(user: &str, host: &str, port: u16) -> Result<()> {
        ensure!(port > 0, "端口应在 1 到 65535 之间");
        ensure!(
            !host.is_empty()
                && host.len() <= 255
                && !host.contains(['/', '\\', '@', '[', ']'])
                && !host.chars().any(|c| c.is_whitespace() || c.is_control()),
            "请输入主机名或 IP 地址，无需协议前缀"
        );
        ensure!(
            !user.is_empty() && user.len() <= 256 && !user.chars().any(char::is_control),
            "请填写用户名"
        );
        Ok(())
    }
}

// Only the connection ID, boot time, PID and start ticks may enter a note key.
// Keep the same compact representation as JSON.stringify in the client.
fn validate_note_key(key: &str) -> Result<()> {
    ensure!(key.len() <= 2048, "进程标识过长");
    let parts: (String, u64, u32, u64) = serde_json::from_str(key).context("进程标识格式错误")?;
    ensure!(
        parts.2 > 0 && serde_json::to_string(&parts)? == key,
        "进程标识无效"
    );
    validate_connection_key(&parts.0)
}

fn validate_connection_key(key: &str) -> Result<()> {
    let (user, address) = key.rsplit_once("@[").context("缺少连接标识")?;
    let (host, port) = address.rsplit_once("]:").context("连接标识格式错误")?;
    let number: u16 = port.parse().context("端口无效")?;
    ensure!(
        !user.contains(char::is_whitespace) && number.to_string() == port,
        "连接标识无效"
    );
    Profile::validate_account(user, host, number)?;
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandGroup {
    pub name: String,
    #[serde(default)]
    pub dir: String,
    pub commands: String,
}

impl CommandGroup {
    fn normalize(&mut self) -> Result<()> {
        self.name = self.name.trim().to_owned();
        let single_line = |c: char| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}');
        ensure!(
            !self.name.is_empty()
                && self.name.chars().count() <= 60
                && self.name.chars().all(single_line),
            "名称需为 1 到 60 个字符的单行文本"
        );
        // Spaces in Linux paths and indentation in scripts are significant.
        ensure!(
            self.dir.is_empty()
                || (self.dir.starts_with('/')
                    && self.dir.chars().count() <= 1024
                    && self.dir.chars().all(single_line)),
            "工作目录须留空或填写不超过 1024 个字符的 Linux 绝对路径"
        );
        ensure!(!self.commands.trim().is_empty(), "命令不能为空");
        ensure!(
            self.commands.len() <= 8192,
            "命令的 UTF-8 长度不能超过 8192 字节"
        );
        ensure!(
            self.commands
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\n' | '\t')),
            "命令中仅允许换行和制表符两种控制字符"
        );
        Ok(())
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub plugin_source: Option<crate::components::Source>,
    pub profiles: Vec<Profile>,
    pub hosts: BTreeMap<String, String>,
    pub commands: BTreeMap<String, Vec<String>>,
    pub notes: BTreeMap<String, String>,
    pub groups: BTreeMap<String, Vec<CommandGroup>>,
    pub options: serde_json::Value,
}

pub struct Store {
    path: PathBuf,
    pub data: Settings,
}

impl Store {
    pub fn load(path: PathBuf) -> Result<Self> {
        let data = match fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .context("连接配置损坏，请备份后修复 connections.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, data })
    }
    pub fn set_process_note(&mut self, key: &str, note: &str) -> Result<String> {
        validate_note_key(key)?;
        ensure!(note.chars().count() <= 50, "进程备注最多 50 个字符");
        ensure!(
            !note
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
            "进程备注仅支持单行文本"
        );
        let note = if note.trim().is_empty() { "" } else { note };
        self.change(|db| {
            if note.is_empty() {
                db.notes.remove(key);
            } else {
                db.notes.insert(key.to_owned(), note.to_owned());
            }
        })?;
        Ok(note.to_owned())
    }
    pub fn set_groups(
        &mut self,
        key: &str,
        mut groups: Vec<CommandGroup>,
    ) -> Result<&[CommandGroup]> {
        validate_connection_key(key)?;
        ensure!(groups.len() <= 100, "每个连接最多保存 100 个命令组");
        for (i, group) in groups.iter_mut().enumerate() {
            group
                .normalize()
                .with_context(|| format!("第 {} 个命令组", i + 1))?;
        }
        self.change(|db| {
            if groups.is_empty() {
                db.groups.remove(key);
            } else {
                db.groups.insert(key.to_owned(), groups);
            }
        })?;
        Ok(self
            .data
            .groups
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default())
    }
    pub fn change(&mut self, update: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut next = self.data.clone();
        update(&mut next);
        use std::io::Write;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let tmp = self
            .path
            .with_extension(format!("{}.{}.new", std::process::id(), nonce));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| -> Result<()> {
            file.write_all(&serde_json::to_vec_pretty(&next)?)?;
            drop(file);
            fs::rename(&tmp, &self.path).context("无法保存连接配置")?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        self.data = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn command_groups_count_characters_and_utf8_bytes_separately() {
        let mut group = CommandGroup {
            name: format!("  {}　", "🚀".repeat(60)),
            dir: format!("/{}", "目".repeat(1023)),
            commands: format!("\t{}\n", "字".repeat(2730)),
        };
        group.normalize().unwrap();
        assert_eq!(group.name, "🚀".repeat(60));
        assert_eq!(group.commands.len(), 8192);
        for field in ["name", "dir", "commands"] {
            let mut over = group.clone();
            match field {
                "name" => over.name.push('a'),
                "dir" => over.dir.push('a'),
                _ => over.commands.push('a'),
            }
            assert!(over.normalize().is_err(), "{field}");
        }
        for (name, dir, commands) in [
            ("  ", "", "pwd"),
            ("测试", "relative", "pwd"),
            ("测试", "/tmp\nfoo", "pwd"),
            ("测试", "/", " \t\n"),
            ("测试", "/", "pwd\r\nls"),
            ("测试", "/", "pwd\u{1b}"),
        ] {
            let mut bad = CommandGroup {
                name: name.into(),
                dir: dir.into(),
                commands: commands.into(),
            };
            assert!(bad.normalize().is_err());
        }
    }

    #[test]
    fn process_note_keys_only_identify_a_single_process() {
        for good in [
            json!(["dev@[host]:22", 1, 1, 0]),
            json!(["root@[2001:db8::1]:2222", 1700000000, 25, 0]),
        ] {
            validate_note_key(&good.to_string()).unwrap();
        }
        for bad in [
            json!(["dev@[host]:22", 1, 0, 0]),
            json!(["dev@[host]:22", 1, 7, -3]),
            json!(["dev@[host]:22", 1.25, 7, 3]),
            json!(["dev@[host]:22", 1, 7, 3, "cmd --arg"]),
            json!(["user@[host]:22 --arg", 1, 7, 3]),
            json!(["user@[host]:0", 1, 7, 3]),
            json!(["unrelated", 1, 7, 3]),
        ] {
            assert!(validate_note_key(&bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn profile_never_serializes_password() {
        let p: Profile = serde_json::from_value(
            json!({"host":"Test.local","user":"dev","port":22,"password":"TOP_SECRET"}),
        )
        .unwrap();
        p.validate().unwrap();
        assert_eq!(p.id(), "dev@[test.local]:22");
        assert!(!serde_json::to_string(&p).unwrap().contains("TOP_SECRET"));
        let mut p = p;
        p.host = "https://test.local".to_string();
        assert!(p.validate().is_err());
        p.host = "::1".to_string();
        p.validate().unwrap();
    }
}
