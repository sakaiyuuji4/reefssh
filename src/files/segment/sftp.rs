//! Restricted SSH accounts may allow the SFTP subsystem but no commands.
//! Rebuild a sibling in bounded chunks, keeping the original path live.
use super::*;

const BLOCK: usize = 32 * 1024;

struct Staged {
    original: Hash,
    payload: Hash,
    replacement: Hash,
    size: u64,
}

impl Save<'_> {
    async fn copy_range(
        &self,
        source: &mut RemoteFile,
        mut count: u64,
        digest: &mut Sha256,
        mut target: Option<&mut RemoteFile>,
        mut extra: Option<&mut Sha256>,
    ) -> Result<()> {
        let mut buf = vec![0u8; BLOCK];
        while count != 0 {
            self.check()?;
            let chunk = &mut buf[..count.min(BLOCK as u64) as usize];
            io(source.read_exact(chunk)).await?;
            digest.update(&*chunk);
            if let Some(other) = &mut extra {
                other.update(&*chunk);
            }
            if let Some(file) = &mut target {
                io(file.write_all(chunk)).await?;
            }
            count -= chunk.len() as u64;
        }
        Ok(())
    }

    async fn verify_handle(&self, file: &mut RemoteFile, size: u64, hash: Hash) -> Result<()> {
        io(file.seek(SeekFrom::Start(0))).await?;
        let mut actual = Sha256::new();
        self.copy_range(file, size, &mut actual, None, None).await?;
        ensure!(
            io(file.read(&mut [0])).await? == 0 && Hash::from(actual.finalize()) == hash,
            conflict()
        );
        Ok(())
    }

    async fn verify_path(&self, name: &str, size: u64, hash: Hash, old: bool) -> Result<()> {
        let check = |attrs: &FileAttributes| {
            attrs.size == Some(size)
                && same_access(self.attrs, attrs)
                && (!old || unchanged(self.attrs, attrs))
        };
        ensure!(check(&regular(self.sftp, name).await?), conflict());
        let mut file = file_request(self.sftp.open(name)).await?;
        ensure!(check(&file_request(file.metadata()).await?), conflict());
        self.verify_handle(&mut file, size, hash).await?;
        io(file.close()).await?;
        ensure!(check(&regular(self.sftp, name).await?), conflict());
        Ok(())
    }

    async fn stage(
        &self,
        old: &mut RemoteFile,
        mut out: RemoteFile,
        data: &mut (impl AsyncRead + Unpin + Send),
    ) -> Result<Staged> {
        let size = self.attrs.size.context(conflict())?;
        let edit = &self.edit;
        let mut original = Sha256::new();
        let mut selected = Sha256::new();
        let mut replacement = Sha256::new();
        self.copy_range(
            old,
            edit.offset,
            &mut original,
            Some(&mut out),
            Some(&mut replacement),
        )
        .await?;
        self.copy_range(old, edit.removed, &mut original, None, Some(&mut selected))
            .await?;
        ensure!(Hash::from(selected.finalize()) == edit.expected, conflict());
        let (payload, len) = self.upload(&mut out, data, Some(&mut replacement)).await?;
        self.building()?;
        self.copy_range(
            old,
            size - edit.offset - edit.removed,
            &mut original,
            Some(&mut out),
            Some(&mut replacement),
        )
        .await?;
        ensure!(io(old.read(&mut [0])).await? == 0, conflict());
        io(out.flush()).await?;

        // FSETSTAT updates the open handle, even if another client renames it.
        let created = file_request(out.metadata()).await?;
        let mut access = FileAttributes::empty();
        if (created.uid, created.gid) != (self.attrs.uid, self.attrs.gid) {
            access.uid = Some(self.attrs.uid.context(conflict())?);
            access.gid = Some(self.attrs.gid.context(conflict())?);
        }
        if created.permissions != self.attrs.permissions || access.uid.is_some() {
            access.permissions = Some(self.attrs.permissions.context(conflict())? & 0o777);
            file_request(out.set_metadata(access)).await?;
            file_request(out.sync_all()).await?;
        }
        ensure!(
            same_access(self.attrs, &file_request(out.metadata()).await?),
            conflict()
        );
        io(out.close()).await?;
        let staged = Staged {
            original: original.finalize().into(),
            payload,
            replacement: replacement.finalize().into(),
            size: (size - edit.removed).checked_add(len).context(conflict())?,
        };
        self.verify_path(&self.temp, staged.size, staged.replacement, false)
            .await?;
        Ok(staged)
    }

    async fn backup(&self, old: &mut RemoteFile, size: u64, digest: Hash) -> Result<bool> {
        let linked = match file_request(self.sftp.hardlink(self.path, self.backup.as_str())).await {
            Ok(supported) => supported,
            Err(SftpError::Status(s))
                if matches!(
                    s.status_code,
                    StatusCode::OpUnsupported | StatusCode::Failure | StatusCode::PermissionDenied
                ) =>
            {
                false
            }
            Err(e) => return Err(e.into()),
        };
        if !linked {
            // Servers lacking hard links still get a recoverable private copy.
            let mut backup = self.create(&self.backup).await?;
            let result: Result<()> = async {
                io(old.seek(SeekFrom::Start(0))).await?;
                let mut hash = Sha256::new();
                self.copy_range(old, size, &mut hash, Some(&mut backup), None)
                    .await?;
                ensure!(Hash::from(hash.finalize()) == digest, conflict());
                finish(backup).await?;
                let mut check = file_request(self.sftp.open(self.backup.as_str())).await?;
                self.verify_handle(&mut check, size, digest).await?;
                io(check.close()).await
            }
            .await;
            if let Err(err) = result {
                let _ = file_request(self.sftp.remove_file(self.backup.as_str())).await;
                return Err(err);
            }
        }
        Ok(linked)
    }

    async fn rename(&self) -> Result<()> {
        // Only Ok(false) means no request was sent. Do not replay a rename
        // when the server might have applied it and lost the response.
        if file_request(self.sftp.posix_rename(&self.temp, self.path)).await? {
            return Ok(());
        }
        const MOVE: &str = r#"
            command -v mv >/dev/null 2>&1 || exit 1
            printf R
            IFS= read -r from && IFS= read -r to || exit 1
            [ -f "$from" ] && [ ! -L "$from" ] && [ -f "$to" ] && [ ! -L "$to" ] ||
                { printf C; exit 1; }
            if mv -f "$from" "$to"; then printf S; else printf E; fi
        "#;
        if !self.path.contains(['\n', '\r'])
            && let Ok(mut stream) = self.command("REEFSSH_MOVE_V1", MOVE).await
        {
            io(stream.write_all(format!("{}\n{}\n", self.temp, self.path).as_bytes())).await?;
            return reply(&mut stream, b"S").await.map(|_| ());
        }
        // Some v3 servers implement replacement in plain RENAME. If they
        // refuse, leave the live path alone. Never unlink it to force a retry.
        file_request(self.sftp.rename(self.temp.as_str(), self.path))
            .await
            .context(unavailable())
    }

    pub(super) async fn via_sftp(
        &self,
        file: RemoteFile,
        data: &mut (impl AsyncRead + Unpin + Send),
    ) -> Result<Hash> {
        let size = self.attrs.size.context(conflict())?;
        let mut old = file_request(self.sftp.open(self.path)).await?;
        ensure!(
            unchanged(self.attrs, &file_request(old.metadata()).await?),
            conflict()
        );
        let staged = self.stage(&mut old, file, data).await?;
        let linked = self.backup(&mut old, size, staged.original).await?;
        let prepare = async {
            if linked {
                self.verify_path(&self.backup, size, staged.original, true)
                    .await?;
            }
            self.verify_path(self.path, size, staged.original, true)
                .await?;
            self.begin_commit()
        }
        .await;
        if let Err(e) = prepare {
            let _ = file_request(self.sftp.remove_file(self.backup.as_str())).await;
            return Err(e);
        }
        self.confirmed(
            async {
                self.rename().await?;
                self.verify_path(self.path, staged.size, staged.replacement, false)
                    .await?;
                // Keep the old handle open across the rename. A writer targeting
                // the former inode must not be silently reported as a clean save.
                self.verify_handle(&mut old, size, staged.original).await?;
                io(old.close()).await?;
                if linked {
                    self.verify_path(&self.backup, size, staged.original, true)
                        .await?;
                }
                file_request(self.sftp.remove_file(self.backup.as_str())).await?;
                Ok(staged.payload)
            }
            .await,
        )
    }
}
