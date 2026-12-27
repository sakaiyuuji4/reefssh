//! SFTP v3 cannot conditionally replace a path. Only write the private,
//! exclusively created copy, and verify it before reporting its name.
use super::*;
use iced::futures::{Stream, StreamExt, stream, stream::FuturesOrdered};
use std::ops::Range;

pub(super) const BLOCK: usize = 32 * 1024;
const WINDOW: usize = 4;

pub(super) fn blocks(
    file: &RemoteFile,
    range: Range<u64>,
    block: usize,
) -> impl Stream<Item = Result<Vec<u8>>> + '_ {
    let end = range.end;
    stream::iter(range.step_by(block))
        .map(move |start| async move {
            let len = (end - start).min(block as u64) as usize;
            let mut bytes = file_request(file.read_at(start, len)).await?;
            while bytes.len() < len {
                ensure!(!bytes.is_empty(), conflict());
                let at = start + bytes.len() as u64;
                let more = file_request(file.read_at(at, len - bytes.len())).await?;
                ensure!(!more.is_empty(), conflict());
                bytes.extend_from_slice(&more);
            }
            Ok(bytes)
        })
        .buffered(WINDOW)
}

impl Save<'_> {
    // Hash in file order even when SFTP replies arrive out of order. Every
    // positional write must be acknowledged, including gaps before the tail.
    async fn consume(
        &self,
        chunks: impl Stream<Item = Result<Vec<u8>>> + Send,
        digest: &mut Sha256,
        dest: Option<(&RemoteFile, u64)>,
    ) -> Result<u64> {
        tokio::pin!(chunks);
        let mut writes = FuturesOrdered::new();
        let mut len = 0u64;
        loop {
            self.check()?;
            let Some(chunk) = chunks.next().await else {
                break;
            };
            let bytes = chunk?;
            digest.update(&bytes);
            let pos = len;
            len = len.checked_add(bytes.len() as u64).context(conflict())?;
            if let Some((file, offset)) = dest {
                let at = offset.checked_add(pos).context(conflict())?;
                writes.push_back(file_request(file.write_at(at, bytes)));
                if writes.len() == WINDOW {
                    writes.next().await.context(conflict())??;
                }
            }
        }
        while let Some(result) = writes.next().await {
            result?;
        }
        Ok(len)
    }

    pub(super) async fn via_sftp(
        &self,
        file: RemoteFile,
        data: &mut (impl AsyncRead + Unpin + Send),
    ) -> Result<()> {
        self.check()?;
        let created = file_request(file.metadata()).await?;
        ensure!(
            created.file_type().is_file()
                && created.size == Some(0)
                && created.permissions.is_some_and(|p| p & 0o7777 == 0o600),
            tr("无法创建私有副本", "Cannot create a private copy.")
        );
        let block = BLOCK.min(file.write_limit());
        ensure!(block > 0, unavailable());
        let size = self.attrs.size.context(conflict())?;
        let old = file_request(self.sftp.open(self.path)).await?;
        ensure!(
            unchanged(self.attrs, &file_request(old.metadata()).await?),
            conflict()
        );

        let from = self.edit.offset;
        let end = from + self.edit.removed;
        let mut selected = Sha256::new();
        self.consume(blocks(&old, from..end, BLOCK), &mut selected, None)
            .await?;
        ensure!(
            Hash::from(selected.finalize()) == self.edit.expected,
            conflict()
        );

        let mut replacement = Sha256::new();
        self.consume(
            blocks(&old, 0..from, block),
            &mut replacement,
            Some((&file, 0)),
        )
        .await?;
        let chunks = stream::try_unfold(data, |data| async move {
            let mut buf = vec![0; block];
            let n = io(data.read(&mut buf)).await?;
            buf.truncate(n);
            Ok::<_, anyhow::Error>((n != 0).then_some((buf, data)))
        });
        let len = self
            .consume(chunks, &mut replacement, Some((&file, from)))
            .await?;
        self.building()?;
        let total = (size - self.edit.removed)
            .checked_add(len)
            .context(conflict())?;
        self.consume(
            blocks(&old, end..size, block),
            &mut replacement,
            Some((&file, from + len)),
        )
        .await?;
        ensure!(
            unchanged(self.attrs, &file_request(old.metadata()).await?),
            conflict()
        );
        io(old.close()).await?;
        file_request(file.sync_all()).await?;
        let saved = file_request(file.metadata()).await?;
        ensure!(
            saved.size == Some(total) && same_access(&created, &saved),
            conflict()
        );
        io(file.close()).await?;

        ensure!(
            unchanged(&saved, &regular(self.sftp, &self.temp).await?),
            conflict()
        );
        let copy = file_request(self.sftp.open(self.temp.as_str())).await?;
        ensure!(
            unchanged(&saved, &file_request(copy.metadata()).await?),
            conflict()
        );
        let mut actual = Sha256::new();
        self.consume(blocks(&copy, 0..total, BLOCK), &mut actual, None)
            .await?;
        ensure!(
            actual.finalize() == replacement.finalize()
                && file_request(copy.read_at(total, 1)).await?.is_empty(),
            conflict()
        );
        io(copy.close()).await?;
        ensure!(
            unchanged(&saved, &regular(self.sftp, &self.temp).await?)
                && unchanged(self.attrs, &regular(self.sftp, self.path).await?),
            conflict()
        );
        self.begin_commit()?;
        Ok(())
    }
}
