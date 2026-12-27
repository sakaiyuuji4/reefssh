//! A picker grants access to a particular item, not to whatever later
//! occupies the same path. A legacy path alone never grants recursion.
use super::{Context, Deserialize, Path, Result, Serialize, ensure, fs, tr};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum UploadSource {
    #[default]
    Unknown,
    File([u64; 5]),
    Folder([u64; 5]),
}

fn changed() -> &'static str {
    tr(
        "上传源已改变或不是所选类型，请重新选择",
        "Upload source changed or has the wrong type. Select it again.",
    )
}

impl UploadSource {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            !matches!(self, Self::Unknown),
            tr(
                "旧上传记录缺少文件标识，请重新选择上传源",
                "This older upload has no file identity. Select the source again."
            )
        );
        Ok(())
    }

    pub(super) fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }

    pub(super) fn require_kind(&self, folders: bool) -> Result<()> {
        self.validate()?;
        ensure!(self.is_file() != folders, changed());
        Ok(())
    }

    pub(super) async fn selection(path: &Path, folders: bool) -> Result<Self> {
        let source = Self::capture(path).await?.context(changed())?;
        source.require_kind(folders)?;
        Ok(source)
    }

    pub(super) async fn verify_path(&self, path: &Path) -> Result<()> {
        self.validate()?;
        ensure!(Self::capture(path).await?.as_ref() == Some(self), changed());
        Ok(())
    }

    // This check covers a swap between examining the path and opening the
    // actual file, including restored slots which bypass Queue::next.
    pub(crate) async fn verify_file(&self, file: &fs::File) -> Result<()> {
        self.require_kind(false)?;
        #[cfg(unix)]
        let actual = Self::unix_metadata(&file.metadata().await?);
        #[cfg(windows)]
        let actual = {
            let handle = file.try_clone().await?;
            tokio::task::spawn_blocking(move || Self::windows_handle(&handle)).await??
        };
        ensure!(actual.as_ref() == Some(self), changed());
        Ok(())
    }

    pub(super) async fn capture(path: &Path) -> Result<Option<Self>> {
        #[cfg(unix)]
        let item = fs::symlink_metadata(path)
            .await
            .map(|m| Self::unix_metadata(&m));
        #[cfg(windows)]
        let item = {
            use std::os::windows::fs::OpenOptionsExt;
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || {
                // Read attributes only. Open directories too, never follow
                // reparse points. No content is read during enumeration.
                let file = std::fs::OpenOptions::new()
                    .access_mode(0x0080) // FILE_READ_ATTRIBUTES
                    .custom_flags(0x0200_0000 | 0x0020_0000)
                    .open(path)?;
                Self::windows_handle(&file)
            })
            .await?
        };
        item.with_context(|| {
            crate::trf!(
                "无法检查上传源 {}",
                "Could not inspect the upload source {}",
                path.display()
            )
        })
    }

    #[cfg(unix)]
    fn unix_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let identity = [
            meta.dev(),
            meta.ino(),
            meta.ctime() as u64,
            meta.ctime_nsec() as u64,
            meta.len(),
        ];
        if meta.is_file() {
            Some(Self::File(identity))
        } else if meta.is_dir() {
            Some(Self::Folder(identity))
        } else {
            None
        }
    }

    #[cfg(windows)]
    fn windows_handle(
        file: &impl std::os::windows::io::AsRawHandle,
    ) -> std::io::Result<Option<Self>> {
        use std::os::windows::io::RawHandle;
        // BY_HANDLE_FILE_INFORMATION consists of DWORD fields and FILETIME
        // low/high DWORD pairs. File indexes are unique within a volume.
        #[repr(C)]
        #[derive(Default)]
        struct FileInfo {
            attrs: u32,
            created: [u32; 2],
            access: [u32; 2],
            written: [u32; 2],
            volume: u32,
            length: [u32; 2],
            links: u32,
            index: [u32; 2],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandle(handle: RawHandle, info: *mut FileInfo) -> i32;
        }
        let mut info = FileInfo::default();
        // SAFETY: the file is borrowed through the call and the output is
        // an initialized, writable BY_HANDLE_FILE_INFORMATION.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if info.attrs & (0x400 | 0x40) != 0 {
            return Ok(None); // REPARSE_POINT / DEVICE
        }
        let pair = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        let identity = [
            u64::from(info.volume),
            pair(info.index[0], info.index[1]),
            pair(info.created[1], info.created[0]),
            pair(info.written[1], info.written[0]),
            pair(info.length[0], info.length[1]),
        ];
        Ok(Some(if info.attrs & 0x10 == 0 {
            Self::File(identity)
        } else {
            Self::Folder(identity)
        }))
    }
}
