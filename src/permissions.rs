//! Single-target SFTP v3 permissions. Never run a shell or open a file for writing.
use crate::files::{parent, remote_path};
use crate::i18n::tr;
use anyhow::{Context, Result, bail, ensure};
use russh_sftp::{
    client::{SftpSession, error::Error as SftpError},
    protocol::{FileAttributes, StatusCode},
};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

const IDLE: Duration = if cfg!(test) {
    Duration::from_millis(1500)
} else {
    Duration::from_secs(12)
};

#[derive(Debug)]
pub(crate) struct Unconfirmed;

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr(
            "权限修改结果未知，请重新查看权限后再决定是否修改",
            "Permission change not confirmed. Check the current permissions before trying again.",
        ))
    }
}

fn path(cmd: &Value) -> Result<&str> {
    let path = cmd["path"]
        .as_str()
        .context(tr("缺少文件路径", "File path missing"))?;
    ensure!(
        remote_path(path) && !path.chars().any(char::is_control),
        tr(
            "请选择根目录下的文件或目录，路径必须是规范的绝对路径",
            "Choose a file or folder below the root using a normalized absolute path."
        )
    );
    ensure!(
        cmd.get("recursive")
            .is_none_or(|flag| flag.as_bool() == Some(false)),
        tr(
            "不支持递归修改权限",
            "Recursive permission changes are unsupported."
        )
    );
    Ok(path)
}

fn mode(value: &Value) -> Result<u32> {
    let bits = value.as_u64().filter(|&n| n <= 0o7777);
    Ok(bits.context(tr(
        "权限值必须是 0 到 4095 的整数（八进制 0000 到 7777）",
        "Enter a mode from 0 to 4095 (octal 0000 to 7777).",
    ))? as u32)
}

fn change(mode: u32) -> FileAttributes {
    // SETSTAT serializes every Some field. Echoing old attributes could truncate
    // an actively written file or change its owner or timestamps.
    FileAttributes {
        permissions: Some(mode),
        ..Default::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Permissions {
    mode: u32,
    kind: u32,
    uid: Option<u32>,
    gid: Option<u32>,
}

impl Permissions {
    fn kind_name(&self) -> &'static str {
        if self.kind == 0o040000 {
            "directory"
        } else {
            "file"
        }
    }

    fn verify_change(&self, cmd: &Value, previous: u32, desired: u32) -> Result<()> {
        ensure!(
            self.mode == previous,
            tr(
                "远程权限已变化，请重新查看后再修改",
                "Remote permissions changed. Refresh them before editing."
            )
        );
        ensure!(
            self.uid.is_some() && self.gid.is_some(),
            tr(
                "服务器未提供完整的 UID 和 GID，无法核实文件归属，仅支持查看权限",
                "The server did not provide both UID and GID. Permissions are read-only until ownership can be verified."
            )
        );
        ensure!(
            cmd["kind"].as_str() == Some(self.kind_name())
                && cmd["uid"].as_u64() == self.uid.map(u64::from)
                && cmd["gid"].as_u64() == self.gid.map(u64::from),
            tr(
                "文件类型或归属已变化，请重新查看后再修改",
                "File type or ownership changed. Refresh before editing."
            )
        );
        ensure!(
            (desired ^ self.mode) & 0o7000 == 0,
            tr(
                "请保留原有特殊权限位，仅可修改读、写和执行权限",
                "Keep the special permission bits. Only read, write and execute permissions can be changed."
            )
        );
        Ok(())
    }

    fn read(attrs: FileAttributes) -> Result<Self> {
        let raw = attrs.permissions.context(tr(
            "服务器未返回权限信息",
            "The server did not return permissions.",
        ))?;
        let kind = raw & 0o170000;
        match kind {
            0o100000 | 0o040000 => {}
            0o120000 => bail!(tr(
                "不能操作符号链接的权限，请打开真实路径",
                "Open the target of the symbolic link to view or change permissions."
            )),
            _ => bail!(tr(
                "仅支持普通文件和目录的权限",
                "Only regular files and directories support this permission check."
            )),
        }
        Ok(Self {
            mode: raw & 0o7777,
            kind,
            uid: attrs.uid,
            gid: attrs.gid,
        })
    }
}

async fn request<T>(operation: impl Future<Output = Result<T, SftpError>>) -> Result<T, SftpError> {
    timeout(IDLE, operation)
        .await
        .unwrap_or(Err(SftpError::Timeout))
}

fn failure(error: SftpError) -> anyhow::Error {
    let message = match &error {
        SftpError::Timeout => tr(
            "等待服务器确认权限操作超时",
            "Timed out waiting for permission confirmation.",
        ),
        SftpError::Status(status) => match status.status_code {
            StatusCode::PermissionDenied => tr(
                "权限不足，请核实当前账号的访问权限和文件归属",
                "Permission denied. Check account access and file ownership.",
            ),
            StatusCode::NoSuchFile => tr(
                "文件或目录不存在，请刷新后重试",
                "File or directory not found. Refresh and try again.",
            ),
            StatusCode::OpUnsupported => tr(
                "服务器不支持此权限操作",
                "The server does not support this permission operation.",
            ),
            _ => tr(
                "服务器未能完成权限操作",
                "The server could not complete the permission operation.",
            ),
        },
        _ => tr(
            "权限操作失败，请检查 SFTP 连接",
            "Permission operation failed. Check your SFTP connection.",
        ),
    };
    anyhow::Error::new(error).context(message)
}

async fn inspect(sftp: &SftpSession, path: &str) -> Result<Permissions> {
    // Canonicalize only the parent so LSTAT can also reject dangling links.
    let parent = parent(path);
    let real = request(sftp.canonicalize(parent)).await.map_err(failure)?;
    ensure!(
        real == parent,
        tr(
            "父目录经过符号链接或路径已改变，请打开真实目录",
            "The parent path contains a symlink or has changed. Open the actual directory."
        )
    );
    let attrs = request(sftp.symlink_metadata(path))
        .await
        .map_err(failure)?;
    Permissions::read(attrs)
}

pub(crate) async fn handle(sftp: &SftpSession, cmd: &Value) -> Result<Value> {
    let path = path(cmd)?;
    let change_to = match cmd["op"].as_str() {
        Some("permissions") => None,
        Some("chmod") => Some((mode(&cmd["previous"])?, mode(&cmd["mode"])?)),
        _ => bail!(tr("未知的权限操作", "Unknown permission operation")),
    };
    let mut info = inspect(sftp, path).await?;
    if let Some((previous, desired)) = change_to {
        info.verify_change(cmd, previous, desired)?;
        if desired != previous {
            // SFTP v3 has no conditional SETSTAT. Do not replay after an
            // ambiguous response or assume success without rereading the path.
            if let Err(error) = request(sftp.set_metadata(path, change(desired))).await {
                let rejected = matches!(&error, SftpError::Status(s) if matches!(
                    s.status_code,
                    StatusCode::PermissionDenied | StatusCode::NoSuchFile
                        | StatusCode::OpUnsupported | StatusCode::Failure
                ));
                let error = failure(error);
                return Err(if rejected {
                    error
                } else {
                    error.context(Unconfirmed)
                });
            }
            let current = inspect(sftp, path).await.context(Unconfirmed)?;
            info.mode = desired;
            if current != info {
                return Err(anyhow::anyhow!(tr(
                    "服务器返回的权限、归属或类型与预期不符",
                    "The server returned unexpected permissions, ownership or file type."
                ))
                .context(Unconfirmed));
            }
        }
    }
    Ok(json!({
        "type":cmd["op"], "path":path,
        "mode":info.mode, "kind":info.kind_name(), "uid":info.uid, "gid":info.gid
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_normalized_single_targets_are_allowed() {
        for invalid in [
            "", "/", ".", "file", "//f", "/a/", "/a//b", "/a/../b", "/./a", "/x\0", "/a\nb",
        ] {
            assert!(path(&json!({"path":invalid})).is_err());
        }
        assert!(path(&json!({"path":"/folder","recursive":true})).is_err());
        assert!(path(&json!({"path":"/资料/a b","recursive":false})).is_ok());
        assert!(path(&json!({"path":format!("/{}", "a".repeat(16384))})).is_err());
    }

    #[test]
    fn modes_use_all_twelve_bits_and_never_write_other_attributes() {
        for invalid in [
            Value::Null,
            json!(false),
            json!(-1),
            json!(4096),
            json!(1.5),
            json!("755"),
        ] {
            assert!(mode(&invalid).is_err());
        }
        for bits in [0, 0o644, 0o2755, 0o7777] {
            assert_eq!(mode(&json!(bits)).unwrap(), bits);
            let attrs = change(bits);
            assert_eq!(attrs.permissions, Some(bits));
            assert!(attrs.size.is_none() && attrs.uid.is_none() && attrs.gid.is_none());
            assert!(attrs.mtime.is_none() && attrs.atime.is_none());
        }
    }

    #[test]
    fn chmod_requires_a_matching_type_owner_group_and_special_bits() {
        let mut info = Permissions::read(FileAttributes {
            permissions: Some(0o102644),
            uid: Some(0),
            gid: Some(500),
            ..Default::default()
        })
        .unwrap();
        let original = json!({"kind":"file","uid":0,"gid":500});
        assert!(info.verify_change(&original, 0o2644, 0o2600).is_ok());
        for desired in [0o600, 0o3600, 0o6600] {
            assert!(info.verify_change(&original, 0o2644, desired).is_err());
        }
        for (field, value) in [
            ("kind", json!("directory")),
            ("uid", json!(1)),
            ("gid", json!(501)),
            ("gid", json!("500")),
            ("uid", Value::Null),
        ] {
            let mut stale = original.clone();
            stale[field] = value;
            assert!(info.verify_change(&stale, 0o2644, 0o2600).is_err());
        }
        assert!(info.verify_change(&json!({}), 0o2644, 0o2600).is_err());
        info.gid = None;
        let partial = json!({"kind":"file","uid":0,"gid":null});
        assert!(info.verify_change(&partial, 0o2644, 0o2600).is_err());
    }

    #[test]
    fn inspection_rejects_links_and_unknown_types() {
        for raw in [
            None,
            Some(0o644),
            Some(0o120777),
            Some(0o010644),
            Some(0o140777),
        ] {
            assert!(
                Permissions::read(FileAttributes {
                    permissions: raw,
                    ..Default::default()
                })
                .is_err()
            );
        }
        let target = Permissions::read(FileAttributes {
            permissions: Some(0o043750),
            uid: Some(0),
            gid: Some(1000),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(target.mode, 0o3750);
        assert_eq!(target.kind_name(), "directory");
        assert_eq!((target.uid, target.gid), (Some(0), Some(1000)));
    }
}
