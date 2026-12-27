// Modified for ReefSSH: see the client patch notes in README.md.
use time::OffsetDateTime;

use super::FileAttributes;

// SSH_FXP_NAME carries raw path bytes, unlike the diagnostic longname.
// Keep bad entries distinguishable from a genuine U+FFFD, even when both
// occur in one READDIR packet. A NUL cannot occur in a POSIX path.
fn filename<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let raw: Vec<u8> = serde_bytes::deserialize(d)?;
    Ok(String::from_utf8(raw).unwrap_or_else(|_| "\0".to_owned()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct File {
    #[serde(deserialize_with = "filename")]
    pub filename: String,
    pub longname: String,
    pub attrs: FileAttributes,
}

impl File {
    /// Omits `longname` and set dummy `attributes`. This is mainly used for `realpath` as per the standard
    pub fn dummy<S: Into<String>>(filename: S) -> Self {
        Self {
            filename: filename.into(),
            longname: "".to_string(),
            attrs: FileAttributes::dummy(),
        }
    }

    /// Implies the use of longname
    pub fn new<S: Into<String>>(filename: S, attrs: FileAttributes) -> Self {
        let mut file = Self {
            filename: filename.into(),
            longname: "".to_string(),
            attrs,
        };
        file.longname = file.longname();
        file
    }

    /// Get formed longname
    pub fn longname(&self) -> String {
        let directory = if self.attrs.is_dir() { "d" } else { "-" };
        let permissions = self.attrs.permissions().to_string();

        let size = self.attrs.size.unwrap_or(0);
        let mtime = self.attrs.mtime.unwrap_or(0);

        let dt = OffsetDateTime::from_unix_timestamp(mtime as i64).expect("u32 timestamps fit");
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][dt.month() as usize - 1];
        let delayed = format!(
            "{} {:02} {} {:02}:{:02}",
            month,
            dt.day(),
            dt.year(),
            dt.hour(),
            dt.minute()
        );

        format!(
            "{directory}{permissions} 0 {} {} {size} {delayed} {}",
            if let Some(user) = &self.attrs.user {
                user.to_string()
            } else {
                self.attrs.uid.unwrap_or(0).to_string()
            },
            if let Some(group) = &self.attrs.group {
                group.to_string()
            } else {
                self.attrs.gid.unwrap_or(0).to_string()
            },
            self.filename
        )
    }
}
