// Modified for ReefSSH: see the client patch notes in README.md.
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{
    error::Error,
    fs::{File, Metadata, ReadDir},
    rawsession::{Limits, SftpResult},
    RawSftpSession,
};
use crate::{
    client::Config,
    extensions::{self, Statvfs},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Features {
    pub hardlink: bool,
    pub posix_rename: bool,
    pub fsync: bool,
    pub statvfs: bool,
    pub expand_path: bool,
    pub limits: Option<Limits>,
    pub max_concurrent_writes: usize,
    pub max_packet_len: u32,
}

/// High-level SFTP implementation for easy interaction with a remote file system.
/// Contains most methods similar to the native [filesystem](std::fs)
pub struct SftpSession {
    session: Arc<RawSftpSession>,
    features: Features,
}

fn resolved_path(reply: crate::protocol::Name) -> SftpResult<String> {
    match reply.files.into_iter().next() {
        Some(file) if !file.filename.contains('\0') => Ok(file.filename),
        Some(_) => Err(Error::UnexpectedBehavior(
            "invalid or non-UTF-8 SFTP path".to_owned(),
        )),
        None => Err(Error::UnexpectedBehavior("no file".to_owned())),
    }
}

impl SftpSession {
    /// Creates a new session by initializing the protocol and extensions
    pub async fn new<S>(stream: S) -> SftpResult<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::new_with_config(stream, Config::default()).await
    }

    /// Creates a new session with custom configuration
    pub async fn new_with_config<S>(stream: S, cfg: Config) -> SftpResult<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let max_concurrent_writes = cfg.max_concurrent_writes;
        let max_packet_len = cfg.max_packet_len;
        let mut session = RawSftpSession::new_with_config(stream, cfg);

        let version = session.init().await?;
        let has_extension = |name, ver| version.extensions.get(name).is_some_and(|v| v == ver);

        let mut features = Features {
            hardlink: has_extension(extensions::HARDLINK, "1"),
            posix_rename: has_extension(extensions::POSIX_RENAME, "1"),
            fsync: has_extension(extensions::FSYNC, "1"),
            statvfs: has_extension(extensions::STATVFS, "2"),
            expand_path: has_extension(extensions::EXPAND_PATH, "1"),
            limits: None,
            max_concurrent_writes,
            max_packet_len,
        };

        if has_extension(extensions::LIMITS, "1") {
            let limits = Limits::from(session.limits().await?);
            session.set_limits(limits);
            features.limits = Some(limits);
            if let Some(plen) = limits.packet_len {
                features.max_packet_len = plen.min(u64::from(max_packet_len)) as u32;
            }
        }

        Ok(Self {
            session: Arc::new(session),
            features,
        })
    }

    /// Set the maximum response time in seconds.
    /// Default: 10 seconds
    pub fn set_timeout(&self, secs: u64) {
        self.session.set_timeout(secs);
    }

    /// Closes the inner channel stream.
    pub async fn close(&self) -> SftpResult<()> {
        self.session.close_session()
    }

    /// Attempts to open a file in read-only mode.
    pub async fn open<T: Into<String>>(&self, filename: T) -> SftpResult<File> {
        self.open_with_flags(filename, OpenFlags::READ).await
    }

    /// Opens a file in write-only mode.
    ///
    /// This function will create a file if it does not exist, and will truncate it if it does.
    pub async fn create<T: Into<String>>(&self, filename: T) -> SftpResult<File> {
        self.open_with_flags(
            filename,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
        )
        .await
    }

    /// Attempts to open or create the file in the specified mode
    pub async fn open_with_flags<T: Into<String>>(
        &self,
        filename: T,
        flags: OpenFlags,
    ) -> SftpResult<File> {
        self.open_with_flags_and_attributes(filename, flags, FileAttributes::empty())
            .await
    }

    /// Attempts to open or create the file in the specified mode and with specified file attributes
    pub async fn open_with_flags_and_attributes<T: Into<String>>(
        &self,
        filename: T,
        flags: OpenFlags,
        attributes: FileAttributes,
    ) -> SftpResult<File> {
        let handle = self.session.open(filename, flags, attributes).await?.handle;
        Ok(File::new(self.session.clone(), handle, self.features))
    }

    /// Requests the remote party for the absolute from the relative path.
    pub async fn canonicalize<T: Into<String>>(&self, path: T) -> SftpResult<String> {
        resolved_path(self.session.realpath(path).await?)
    }

    /// Creates a new empty directory.
    pub async fn create_dir<T: Into<String>>(&self, path: T) -> SftpResult<()> {
        self.session
            .mkdir(path, FileAttributes::empty())
            .await
            .map(|_| ())
    }

    /// Reads the contents of a file located at the specified path to the end.
    pub async fn read<P: Into<String>>(&self, path: P) -> SftpResult<Vec<u8>> {
        let mut file = self.open(path).await?;
        let mut buffer = Vec::new();

        file.read_to_end(&mut buffer).await?;

        Ok(buffer)
    }

    /// Writes the contents to a file whose path is specified.
    pub async fn write<P: Into<String>>(&self, path: P, data: &[u8]) -> SftpResult<()> {
        let mut file = self.open_with_flags(path, OpenFlags::WRITE).await?;
        file.write_all(data).await?;
        Ok(())
    }

    /// Checks a file or folder exists at the specified path
    pub async fn try_exists<P: Into<String>>(&self, path: P) -> SftpResult<bool> {
        match self.metadata(path).await {
            Ok(_) => Ok(true),
            Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Returns an iterator over the entries within a directory.
    pub async fn read_dir<P: Into<String>>(&self, path: P) -> SftpResult<ReadDir> {
        let path = path.into();
        let parent = Arc::from(path.as_str());
        let mut entries = std::collections::VecDeque::new();
        let complete = self
            .read_dir_batches(path, 100_000, 32 * 1024 * 1024, |batch| {
                entries.extend(batch.entries);
                true
            })
            .await?;
        if !complete {
            // Recursive copies must never silently omit part of a directory.
            return Err(Error::Limited("directory limit exceeded".to_owned()));
        }
        Ok(ReadDir { parent, entries })
    }

    /// Deliver each READDIR reply separately and bound the work before
    /// reading the next packet. False means the callback stopped early or a
    /// directory budget was reached. The handle is closed in either case.
    pub async fn read_dir_batches<P: Into<String>, F: FnMut(ReadDir) -> bool>(
        &self,
        path: P,
        max_entries: usize,
        max_bytes: usize,
        mut visit: F,
    ) -> SftpResult<bool> {
        let path = path.into();
        let parent: Arc<str> = Arc::from(path.as_str());
        let handle = self.session.opendir(path).await?.handle;
        let (mut count, mut bytes) = (0usize, 0usize);
        let outcome = loop {
            match self.session.readdir(handle.as_slice()).await {
                Ok(name) => {
                    if name.files.is_empty() {
                        break Ok(true);
                    }
                    let mut entries = std::collections::VecDeque::new();
                    for file in name.files {
                        count = count.saturating_add(1);
                        bytes =
                            bytes.saturating_add(file.filename.len() + file.longname.len() + 128);
                        if count > max_entries || bytes > max_bytes {
                            break;
                        }
                        if file.filename != "." && file.filename != ".." {
                            entries.push_back((file.filename, file.attrs));
                        }
                    }
                    if !entries.is_empty()
                        && !visit(ReadDir {
                            parent: parent.clone(),
                            entries,
                        })
                    {
                        break Ok(false);
                    }
                    if count > max_entries || bytes > max_bytes {
                        break Ok(false);
                    }
                }
                Err(Error::Status(status)) if status.status_code == StatusCode::Eof => {
                    break Ok(true)
                }
                Err(err) => break Err(err),
            }
        };
        let closed = self.session.close(handle).await;
        let complete = outcome?;
        closed.map(|_| complete)
    }

    /// Reads a symbolic link, returning the file that the link points to.
    pub async fn read_link<P: Into<String>>(&self, path: P) -> SftpResult<String> {
        resolved_path(self.session.readlink(path).await?)
    }

    /// Removes the specified folder.
    pub async fn remove_dir<P: Into<String>>(&self, path: P) -> SftpResult<()> {
        self.session.rmdir(path).await.map(|_| ())
    }

    /// Removes the specified file.
    pub async fn remove_file<T: Into<String>>(&self, filename: T) -> SftpResult<()> {
        self.session.remove(filename).await.map(|_| ())
    }

    /// Rename a file or directory to a new name.
    pub async fn rename<O, N>(&self, oldpath: O, newpath: N) -> SftpResult<()>
    where
        O: Into<String>,
        N: Into<String>,
    {
        self.session.rename(oldpath, newpath).await.map(|_| ())
    }

    /// Atomically rename `old` to `new`, replacing the destination if present.
    /// Only `Ok(false)` means the extension was not negotiated and no request
    /// was sent. An error can mean the server applied the rename but lost its reply.
    pub async fn posix_rename(&self, old: &str, new: &str) -> SftpResult<bool> {
        if !self.features.posix_rename {
            return Ok(false);
        }
        self.session.posix_rename(old, new).await.map(|_| true)
    }

    /// Creates a symlink of the specified target.
    pub async fn symlink<P, T>(&self, path: P, target: T) -> SftpResult<()>
    where
        P: Into<String>,
        T: Into<String>,
    {
        self.session.symlink(path, target).await.map(|_| ())
    }

    /// Queries metadata about the remote file.
    pub async fn metadata<P: Into<String>>(&self, path: P) -> SftpResult<Metadata> {
        Ok(self.session.stat(path).await?.attrs)
    }

    /// Sets metadata for a remote file.
    pub async fn set_metadata<P: Into<String>>(
        &self,
        path: P,
        metadata: Metadata,
    ) -> Result<(), Error> {
        self.session.setstat(path, metadata).await.map(|_| ())
    }

    pub async fn symlink_metadata<P: Into<String>>(&self, path: P) -> SftpResult<Metadata> {
        Ok(self.session.lstat(path).await?.attrs)
    }

    pub async fn hardlink<O, N>(&self, oldpath: O, newpath: N) -> SftpResult<bool>
    where
        O: Into<String>,
        N: Into<String>,
    {
        if !self.features.hardlink {
            return Ok(false);
        }

        self.session.hardlink(oldpath, newpath).await.map(|_| true)
    }

    /// Performs a statvfs on the remote file system path.
    /// Returns `Ok(None)` if the remote SFTP server does not support `statvfs@openssh.com` extension v2.
    pub async fn fs_info<P: Into<String>>(&self, path: P) -> SftpResult<Option<Statvfs>> {
        if !self.features.statvfs {
            return Ok(None);
        }

        self.session.statvfs(path).await.map(Some)
    }

    /// Expands a `~`/`~user`-prefixed or relative path and returns its canonicalized absolute form.
    /// Returns `Ok(None)` if the remote SFTP server does not support `expand-path@openssh.com` extension v1.
    pub async fn expand_path<P: Into<String>>(&self, path: P) -> SftpResult<Option<String>> {
        if !self.features.expand_path {
            return Ok(None);
        }

        resolved_path(self.session.expand_path(path).await?).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        protocol::{Data, ExtendedReply, Handle, Packet, Version},
        utils::read_packet,
    };
    use bytes::Bytes;
    use tokio::io::{duplex, DuplexStream};

    async fn receive(server: &mut DuplexStream) -> Packet {
        let mut frame = read_packet(server, 1024).await.unwrap();
        Packet::try_from(&mut frame).unwrap()
    }

    async fn respond(server: &mut DuplexStream, packet: Packet) {
        server
            .write_all(&Bytes::try_from(packet).unwrap())
            .await
            .unwrap();
    }

    async fn limited_file(packet: u64, write: u64) -> (File, DuplexStream) {
        let (client, mut server) = duplex(1024);
        let (_, file) = tokio::join!(
            async {
                assert!(matches!(receive(&mut server).await, Packet::Init(_)));
                let mut version = Version::new();
                version
                    .extensions
                    .insert(extensions::LIMITS.into(), "1".into());
                respond(&mut server, Packet::Version(version)).await;
                let Packet::Extended(request) = receive(&mut server).await else {
                    panic!("expected limits request");
                };
                assert_eq!(request.request, extensions::LIMITS);
                let reply = ExtendedReply {
                    id: request.id,
                    data: [packet, 3, write, 0]
                        .into_iter()
                        .flat_map(u64::to_be_bytes)
                        .collect(),
                };
                respond(&mut server, Packet::ExtendedReply(reply)).await;
                let Packet::Open(open) = receive(&mut server).await else {
                    panic!("expected open");
                };
                let handle = Handle {
                    id: open.id,
                    handle: vec![0, 255, 0, 1],
                };
                respond(&mut server, Packet::Handle(handle)).await;
            },
            async {
                let session = SftpSession::new(client).await.unwrap();
                session
                    .open_with_flags("f", OpenFlags::READ | OpenFlags::WRITE)
                    .await
                    .unwrap()
            }
        );
        (file, server)
    }

    #[tokio::test]
    async fn sequential_writes_fit_the_entire_frame_and_server_write_limit() {
        // 64 bytes minus frame length, WRITE fields and a four-byte handle.
        for (advertised, payload) in [(0, 35), (128, 35), (17, 17)] {
            let (mut file, mut server) = limited_file(64, advertised).await;
            assert_eq!(file.write_limit(), payload);
            let data = [1; 70];
            file.write_all(&data).await.unwrap();
            for (index, chunk) in data.chunks(payload).enumerate() {
                let Packet::Write(write) = receive(&mut server).await else {
                    panic!("expected write");
                };
                assert_eq!(write.offset, (index * payload) as u64);
                assert_eq!(write.data, chunk);
                respond(
                    &mut server,
                    Packet::status(write.id, StatusCode::Ok, "", ""),
                )
                .await;
            }
            file.flush().await.unwrap();
        }
    }

    #[tokio::test]
    async fn sequential_write_rejects_a_packet_with_no_room_for_data() {
        let (mut file, _server) = limited_file(29, 0).await;
        assert_eq!(file.write(&[]).await.unwrap(), 0);
        assert!(file.write(&[1]).await.is_err());
    }

    #[tokio::test]
    async fn sequential_read_checks_the_requested_length_even_with_a_larger_buffer() {
        let (mut file, mut server) = limited_file(64, 0).await;
        let mut buf = [0; 16];
        let (result, ()) = tokio::join!(file.read(&mut buf), async {
            let Packet::Read(read) = receive(&mut server).await else {
                panic!("expected read");
            };
            assert_eq!(read.len, 3);
            let reply = Data {
                id: read.id,
                data: vec![1; 4],
            };
            respond(&mut server, Packet::Data(reply)).await;
        });
        assert!(result.is_err());
        assert_eq!(buf, [0; 16]);
    }

    async fn negotiate(version: Option<&str>) -> (SftpSession, DuplexStream) {
        let (client, mut server) = duplex(1024);
        let mut reply = Version::new();
        if let Some(value) = version {
            reply
                .extensions
                .insert("posix-rename@openssh.com".into(), value.into());
        }
        let (session, ()) = tokio::join!(SftpSession::new(client), async {
            let mut init = read_packet(&mut server, 1024).await.unwrap();
            assert!(matches!(Packet::try_from(&mut init), Ok(Packet::Init(_))));
            let bytes = Bytes::try_from(Packet::Version(reply)).unwrap();
            server.write_all(&bytes).await.unwrap();
        });
        (session.unwrap(), server)
    }

    #[tokio::test]
    async fn posix_rename_requires_version_one_and_sends_nothing_otherwise() {
        for advertised in [None, Some("2")] {
            let (session, mut server) = negotiate(advertised).await;
            assert!(!session.posix_rename("/tmp", "/dst").await.unwrap());
            session.close().await.unwrap();
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn posix_rename_encodes_paths_and_propagates_server_errors() {
        for code in [
            StatusCode::Ok,
            StatusCode::PermissionDenied,
            StatusCode::OpUnsupported,
        ] {
            let (session, mut server) = negotiate(Some("1")).await;
            let (result, ()) = tokio::join!(session.posix_rename("/临", "/a b"), async {
                let mut frame = read_packet(&mut server, 1024).await.unwrap();
                let Packet::Extended(request) = Packet::try_from(&mut frame).unwrap() else {
                    panic!("expected an extended request");
                };
                assert_eq!(request.request, "posix-rename@openssh.com");
                assert_eq!(request.data, b"\0\0\0\x04/\xe4\xb8\xb4\0\0\0\x04/a b");
                let reply = Packet::status(request.id, code, "", "");
                server
                    .write_all(&Bytes::try_from(reply).unwrap())
                    .await
                    .unwrap();
            });
            if code == StatusCode::Ok {
                assert!(result.unwrap());
            } else {
                assert!(matches!(result, Err(Error::Status(s)) if s.status_code == code));
            }
            session.close().await.unwrap();
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn posix_rename_lost_acknowledgement_is_an_error() {
        let (session, mut server) = negotiate(Some("1")).await;
        let (result, ()) = tokio::join!(session.posix_rename("/tmp", "/dst"), async move {
            read_packet(&mut server, 1024).await.unwrap();
            drop(server);
        });
        assert!(result.is_err());
    }
}
