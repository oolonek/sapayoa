//! Zenodo DOI resolution and file streaming via zenodo-rs.
use crate::{Download, Inventory, RemoteFile, safe_relative_path};
use futures_util::{Stream, StreamExt};
use indicatif::ProgressBar;
use md5::Md5;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tempfile::NamedTempFile;
use zenodo_rs::{ArtifactSelector, Record, RecordId, ZenodoClient};

pub(crate) struct Source {
    client: ZenodoClient,
    runtime: tokio::runtime::Runtime,
}

impl Source {
    pub(crate) fn new() -> Result<Self, Box<dyn Error>> {
        let client = ZenodoClient::anonymous_builder()
            .user_agent(concat!(
                "sapayoa/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/oolonek/sapayoa)"
            ))
            .request_timeout(Duration::from_secs(180))
            .build()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(Self { client, runtime })
    }

    pub(crate) fn list(&self, doi: &str) -> Result<Inventory, Box<dyn Error>> {
        let requested = zenodo_rs::Doi::new(doi)?;
        let record = self.runtime.block_on(async {
            let initial = self.client.get_record_by_doi(&requested).await?;
            if initial.conceptdoi.as_ref() == Some(&requested)
                && initial.doi.as_ref() != Some(&requested)
            {
                self.client.resolve_latest_version(initial.id).await
            } else {
                Ok(initial)
            }
        })?;
        parse_record(record, requested.as_str())
    }

    /// Stream a pinned record file and verify its published MD5 before publishing locally.
    pub(crate) fn download(
        &self,
        record: RecordId,
        path: &Path,
        target: &Path,
        expected_size: u64,
        expected_md5: Option<&str>,
        progress: &ProgressBar,
    ) -> Result<String, Box<dyn Error>> {
        let expected_md5 = expected_md5.ok_or("Zenodo file is missing its checksum")?;
        let key = path.to_str().ok_or("Zenodo file path is not UTF-8")?;
        let download = self.runtime.block_on(
            self.client
                .open_artifact(&ArtifactSelector::file(record, key)),
        )?;
        self.runtime.block_on(store_stream(
            download.stream,
            target,
            expected_size,
            expected_md5,
            progress,
        ))
    }
}

/// Consume a Zenodo byte stream once; publish only after size and MD5 are verified.
async fn store_stream<S, B, E>(
    mut stream: S,
    target: &Path,
    expected_size: u64,
    expected_md5: &str,
    progress: &ProgressBar,
) -> Result<String, Box<dyn Error>>
where
    S: Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
    E: Error + 'static,
{
    let parent = target.parent().ok_or("destination has no parent")?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    let mut size = 0_u64;
    let mut sha256 = Sha256::new();
    let mut md5 = Md5::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let bytes = chunk.as_ref();
        size += bytes.len() as u64;
        if size > expected_size {
            return Err(format!("download exceeds listed size: {}", target.display()).into());
        }
        temporary.write_all(bytes)?;
        sha256.update(bytes);
        md5.update(bytes);
        progress.inc(bytes.len() as u64);
    }
    if size != expected_size {
        return Err(format!(
            "download size mismatch: {} (got {size}, expected {expected_size})",
            target.display()
        )
        .into());
    }
    if format!("{:x}", md5.finalize()) != expected_md5 {
        return Err(format!("source MD5 mismatch: {}", target.display()).into());
    }
    temporary.as_file_mut().sync_all()?;
    temporary.persist_noclobber(target)?;
    Ok(format!("{:x}", sha256.finalize()))
}

fn parse_record(record: Record, requested_doi: &str) -> Result<Inventory, Box<dyn Error>> {
    if record.doi.as_ref().map(zenodo_rs::Doi::as_str) != Some(requested_doi)
        && record.conceptdoi.as_ref().map(zenodo_rs::Doi::as_str) != Some(requested_doi)
    {
        return Err("Zenodo resolved to a different DOI".into());
    }
    if record.files.is_empty() {
        return Err("Zenodo record contains no files".into());
    }
    let files = record
        .files
        .into_iter()
        .map(|file| {
            let path = safe_relative_path(&file.key)?;
            let checksum = file
                .checksum
                .as_deref()
                .and_then(|value| value.strip_prefix("md5:"))
                .filter(|hash| hash.len() == 32 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
                .ok_or("Zenodo file has no valid MD5 checksum")?;
            let url = file
                .download_url()
                .ok_or("Zenodo file has no download link")?;
            if url.scheme() != "https"
                || url.host_str() != Some("zenodo.org")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Zenodo file link is not a trusted HTTPS URL".into());
            }
            Ok(RemoteFile {
                path,
                size: file.size,
                download: Download::Zenodo {
                    record: record.id,
                    source: url.clone(),
                },
                md5: Some(checksum.to_ascii_lowercase()),
            })
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    Ok(Inventory {
        doi: requested_doi.to_owned(),
        accession: format!("zenodo:{}", record.id.0),
        version: record
            .metadata
            .version
            .filter(|version| !version.is_empty())
            .unwrap_or_else(|| format!("record-{}", record.id.0)),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_concept_doi_to_a_concrete_version_and_checks_links() {
        let fixture = r#"{"id":10018590,"recid":"10018590","doi":"10.5281/zenodo.10018590","conceptdoi":"10.5281/zenodo.10018264","metadata":{"title":"Example","version":"0.2"},"files":[{"id":"file-1","key":"data/toy set.zip","size":3,"checksum":"md5:900150983cd24fb0d6963f7d28e17f72","links":{"self":"https://zenodo.org/api/records/10018590/files/toy%20set.zip/content"}}]}"#;
        let record: Record = serde_json::from_str(fixture).unwrap();
        let inventory = parse_record(record, "10.5281/zenodo.10018264").unwrap();
        assert_eq!(inventory.accession, "zenodo:10018590");
        assert_eq!(inventory.version, "0.2");
        assert_eq!(
            inventory.files[0].path,
            std::path::Path::new("data/toy set.zip")
        );
        assert_eq!(
            inventory.files[0].md5.as_deref(),
            Some("900150983cd24fb0d6963f7d28e17f72")
        );
        assert!(
            parse_record(
                serde_json::from_str(&fixture.replace("data/toy set.zip", "../escape")).unwrap(),
                "10.5281/zenodo.10018264"
            )
            .is_err()
        );
        assert!(
            parse_record(
                serde_json::from_str(&fixture.replace("https://zenodo.org/", "http://evil.test/"))
                    .unwrap(),
                "10.5281/zenodo.10018264"
            )
            .is_err()
        );
    }
    #[test]
    fn publishes_only_size_and_md5_verified_streams() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("archive.zip");
        let bar = ProgressBar::hidden();
        let stream = || futures_util::stream::iter([Ok::<_, std::io::Error>(&b"abc"[..])]);
        assert!(
            runtime
                .block_on(store_stream(
                    stream(),
                    &target,
                    4,
                    "900150983cd24fb0d6963f7d28e17f72",
                    &bar
                ))
                .is_err()
        );
        assert!(!target.exists());
        assert!(
            runtime
                .block_on(store_stream(
                    stream(),
                    &target,
                    3,
                    "00000000000000000000000000000000",
                    &bar
                ))
                .is_err()
        );
        assert!(!target.exists());
        let digest = runtime
            .block_on(store_stream(
                stream(),
                &target,
                3,
                "900150983cd24fb0d6963f7d28e17f72",
                &bar,
            ))
            .unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"abc");
        assert!(
            runtime
                .block_on(store_stream(
                    stream(),
                    &target,
                    3,
                    "900150983cd24fb0d6963f7d28e17f72",
                    &bar
                ))
                .is_err()
        );
    }
}
