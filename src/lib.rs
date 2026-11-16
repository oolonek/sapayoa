//! Fetch public datasets with verified local files and per-file provenance.
mod massive;
mod zenodo;

use indicatif::{ProgressBar, ProgressStyle};

use reqwest::blocking::Client;
use reqwest::header::RETRY_AFTER;
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

/// One successfully stored file; appended to `sapayoa-manifest.jsonl` after verification.
#[derive(Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub doi: String,
    pub accession: String,
    /// Published dataset version or release label.
    pub version: String,
    pub path: PathBuf,
    pub source: String,
    pub size: u64,
    pub sha256: String,
    /// Source-provided checksum, when available (e.g. Zenodo's MD5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_checksum: Option<String>,
}

struct Inventory {
    doi: String,
    accession: String,
    version: String,
    files: Vec<RemoteFile>,
}

struct RemoteFile {
    path: PathBuf,
    size: u64,
    download: Download,
    md5: Option<String>,
}

enum Download {
    Ftps {
        source_path: Option<PathBuf>,
    },
    Zenodo {
        record: zenodo_rs::RecordId,
        source: Url,
    },
}

fn safe_relative_path(relative: &str) -> Result<PathBuf, Box<dyn Error>> {
    let path = Path::new(relative);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || relative
            .split('/')
            .any(|part| part == "." || part == ".." || part.is_empty())
        || relative.contains(['\\', '\n', '\r'])
    {
        return Err("unsafe dataset file path".into());
    }
    Ok(path.to_owned())
}

/// Download files from a supported DOI (or its `https://doi.org/` URL).
///
/// Existing files are only reused when their recorded checksum and size match. Untracked
/// existing files are never overwritten. A failed transfer leaves no partial destination file.
/// A terminal progress bar tracks selected bytes and files; `verbose` prints individual receipts.
/// MassIVE may use two independent FTPS sessions; Zenodo uses one download stream.
pub fn fetch(
    doi: &str,
    output: &Path,
    max_files: Option<usize>,
    jobs: usize,
    verbose: bool,
) -> Result<(), Box<dyn Error>> {
    let mut last_request = None;
    let doi = doi.strip_prefix("https://doi.org/").unwrap_or(doi);
    if !(1..=2).contains(&jobs) {
        return Err("--jobs must be 1 or 2".into());
    }
    if jobs > 1 && doi != massive::DOI {
        return Err("--jobs 2 is currently supported only for MassIVE".into());
    }
    let mut zenodo_source = None;
    let dataset = if doi == massive::DOI {
        let client = Client::builder()
            .user_agent(concat!(
                "sapayoa/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/oolonek/sapayoa)"
            ))
            .timeout(Duration::from_secs(180))
            .build()?;
        massive::list(&client, &mut last_request)?
    } else {
        let source = zenodo::Source::new()?;
        let inventory = source.list(doi)?;
        zenodo_source = Some(source);
        inventory
    };
    let files = &dataset.files;
    let selected = max_files.unwrap_or(files.len()).min(files.len());
    let bytes: u64 = files.iter().take(selected).map(|file| file.size).sum();
    eprintln!(
        "{} {}: {} files ({} bytes); selected {} files ({} bytes)",
        dataset.doi,
        dataset.accession,
        files.len(),
        files.iter().map(|file| file.size).sum::<u64>(),
        selected,
        bytes
    );
    let progress = ProgressBar::new(bytes);
    progress.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} [{elapsed_precise}] [{bar:35.cyan/blue}] {bytes}/{total_bytes} ({percent}%) {msg}",
        )?
        .progress_chars("█▉▊▋▌▍▎▏ "),
    );
    progress.enable_steady_tick(Duration::from_millis(120));
    fs::create_dir_all(output)?;
    let manifest_path = output.join("sapayoa-manifest.jsonl");
    let recorded = load_manifest(&manifest_path, &dataset)?;
    let mut manifest = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&manifest_path)?;
    let mut seen = HashSet::new();
    let mut completed = 0;
    let mut pending = Vec::new();
    for remote in files.iter().take(selected) {
        if !seen.insert(&remote.path) {
            return Err(format!("duplicate remote file: {}", remote.path.display()).into());
        }
        let target = output.join(&remote.path);
        safe_parent(output, &remote.path)?;
        if let Some(previous) = recorded.get(&remote.path) {
            if previous.version != dataset.version
                || previous.size != remote.size
                || previous
                    .source_checksum
                    .as_deref()
                    .and_then(|checksum| checksum.strip_prefix("md5:"))
                    != remote.md5.as_deref()
            {
                return Err(format!("remote file changed: {}", remote.path.display()).into());
            }
            if !target
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_file())
                || hash_file(&target)? != previous.sha256
            {
                return Err(
                    format!("recorded file missing or modified: {}", target.display()).into(),
                );
            }
            progress.inc(remote.size);
            completed += 1;
            if verbose {
                progress.println(format!("verified {}", remote.path.display()));
            }
        } else {
            if target.exists() || target.symlink_metadata().is_ok() {
                return Err(format!("untracked destination exists: {}", target.display()).into());
            }
            pending.push(remote);
        }
    }
    if jobs == 2 && doi == massive::DOI {
        download_parallel(&pending, output, &progress, jobs, |index, hash| {
            let remote = pending[index];
            append_receipt(
                &mut manifest,
                &dataset,
                remote,
                hash,
                massive::ftps_url(massive::source_path(remote)).to_string(),
                &progress,
                verbose,
            )?;
            completed += 1;
            progress.set_message(format!("{completed}/{selected} files"));
            Ok(())
        })?;
    } else {
        let mut ftp = None;
        for remote in pending {
            progress.set_message(format!("{}/{selected} files", completed + 1));
            let target = output.join(&remote.path);
            let (hash, source) = match &remote.download {
                Download::Ftps { .. } => {
                    if ftp.is_none() {
                        ftp = Some(massive::connect_ftps()?);
                    }
                    let hash = massive::download(
                        ftp.as_mut().expect("connected FTPS session"),
                        remote,
                        &target,
                        &progress,
                    )?;
                    (
                        hash,
                        massive::ftps_url(massive::source_path(remote)).to_string(),
                    )
                }
                Download::Zenodo { record, source } => {
                    let hash = zenodo_source
                        .as_ref()
                        .expect("Zenodo source resolved")
                        .download(
                            *record,
                            &remote.path,
                            &target,
                            remote.size,
                            remote.md5.as_deref(),
                            &progress,
                        )?;
                    (hash, source.to_string())
                }
            };
            append_receipt(
                &mut manifest,
                &dataset,
                remote,
                hash,
                source,
                &progress,
                verbose,
            )?;
            completed += 1;
        }
    }
    progress.finish_with_message(format!("{completed} files complete"));
    Ok(())
}

fn append_receipt(
    manifest: &mut File,
    dataset: &Inventory,
    remote: &RemoteFile,
    sha256: String,
    source: String,
    progress: &ProgressBar,
    verbose: bool,
) -> Result<(), Box<dyn Error>> {
    let receipt = Receipt {
        doi: dataset.doi.clone(),
        accession: dataset.accession.clone(),
        version: dataset.version.clone(),
        path: remote.path.clone(),
        source,
        size: remote.size,
        sha256,
        source_checksum: remote.md5.as_ref().map(|md5| format!("md5:{md5}")),
    };
    serde_json::to_writer(&mut *manifest, &receipt)?;
    manifest.write_all(b"\n")?;
    manifest.sync_data()?;
    if verbose {
        progress.println(format!(
            "stored {} sha256:{}",
            receipt.path.display(),
            receipt.sha256
        ));
    }
    Ok(())
}

/// Each worker owns one FTPS session; only the caller writes provenance receipts.
fn download_parallel(
    pending: &[&RemoteFile],
    output: &Path,
    progress: &ProgressBar,
    jobs: usize,
    mut commit: impl FnMut(usize, String) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let first_error = thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..jobs.min(pending.len()) {
            let sender = sender.clone();
            let next = &next;
            let stop = &stop;
            scope.spawn(move || {
                let mut ftp = None;
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(remote) = pending.get(index) else {
                        break;
                    };
                    let result = (|| {
                        if ftp.is_none() {
                            ftp = Some(massive::connect_ftps()?);
                        }
                        massive::download(
                            ftp.as_mut().expect("connected FTPS session"),
                            remote,
                            &output.join(&remote.path),
                            progress,
                        )
                    })()
                    .map_err(|error| error.to_string());
                    if result.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if sender.send((index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut first_error = None;
        for (index, result) in receiver {
            match result {
                Ok(hash) => {
                    if let Err(error) = commit(index, hash) {
                        stop.store(true, Ordering::Relaxed);
                        first_error.get_or_insert_with(|| error.to_string());
                    }
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error
    });
    match first_error {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

/// Space requests apart and honor 429 responses without hammering the public repository.
pub(crate) fn request_with_pacing(
    client: &Client,
    url: &Url,
    last_request: &mut Option<Instant>,
) -> Result<reqwest::blocking::Response, Box<dyn Error>> {
    for attempt in 0..5 {
        if let Some(last) = last_request {
            let interval = Duration::from_secs(5);
            if let Some(pause) = interval.checked_sub(last.elapsed()) {
                thread::sleep(pause);
            }
        }
        *last_request = Some(Instant::now());
        let response = client.get(url.clone()).send()?;
        if response.status() != StatusCode::TOO_MANY_REQUESTS {
            return Ok(response.error_for_status()?);
        }
        if attempt == 4 {
            return Err("MassIVE is still rate-limiting after five attempts; resume later".into());
        }
        let fallback = 60_u64 << attempt;
        let delay = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(fallback)
            .max(fallback);
        eprintln!("MassIVE returned 429; waiting {delay}s before retry");
        thread::sleep(Duration::from_secs(delay));
    }
    unreachable!("attempt loop returns or errors")
}

/// Stream to a sibling temporary file, publishing only a complete, size-checked download.
fn store_response<R: Read>(
    mut response: R,
    target: &Path,
    expected: u64,
    progress: &ProgressBar,
    finish: impl FnOnce(R) -> Result<(), Box<dyn Error>>,
) -> Result<String, Box<dyn Error>>
where
    R: Read,
{
    let parent = target.parent().ok_or("destination has no parent")?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 65536];
    loop {
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > expected {
            return Err(format!("download exceeds listed size: {}", target.display()).into());
        }
        temporary.write_all(&buffer[..count])?;
        hasher.update(&buffer[..count]);
        progress.inc(count as u64);
    }
    if size != expected {
        return Err(format!(
            "download size mismatch: {} (got {size}, expected {expected})",
            target.display()
        )
        .into());
    }
    finish(response)?;
    temporary.as_file_mut().sync_all()?;
    temporary.persist_noclobber(target)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn safe_parent(output: &Path, relative: &Path) -> io::Result<()> {
    let mut dir = output.to_owned();
    for component in relative.parent().into_iter().flat_map(Path::components) {
        dir.push(component.as_os_str());
        if dir.symlink_metadata().is_ok() {
            if !dir.symlink_metadata()?.file_type().is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "destination directory is not a real directory",
                ));
            }
        } else {
            fs::create_dir(&dir)?;
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn load_manifest(
    path: &Path,
    dataset: &Inventory,
) -> Result<HashMap<PathBuf, Receipt>, Box<dyn Error>> {
    let mut records = HashMap::new();
    if !path.exists() {
        return Ok(records);
    }
    for line in BufReader::new(File::open(path)?).lines() {
        let receipt: Receipt = serde_json::from_str(&line?)?;
        if receipt.doi != dataset.doi || receipt.accession != dataset.accession {
            return Err("manifest contains a different dataset".into());
        }
        if records.insert(receipt.path.clone(), receipt).is_some() {
            return Err("manifest contains duplicate file paths".into());
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_complete_downloads_and_hashes_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("data.mzML");
        let progress = ProgressBar::hidden();
        assert!(store_response(&b"ab"[..], &destination, 3, &progress, |_| Ok(())).is_err());
        assert!(!destination.exists());
        assert!(store_response(&b"abcd"[..], &destination, 3, &progress, |_| Ok(())).is_err());
        assert!(!destination.exists());
        let digest = store_response(&b"abc"[..], &destination, 3, &progress, |_| Ok(())).unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(fs::read(&destination).unwrap(), b"abc");
        assert!(store_response(&b"xyz"[..], &destination, 3, &progress, |_| Ok(())).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"abc");
        let rejected = dir.path().join("rejected.mzML");
        assert!(
            store_response(&b"abc"[..], &rejected, 3, &progress, |_| Err(
                "server rejected transfer".into()
            ))
            .is_err()
        );
        assert!(!rejected.exists());
        fs::write(&destination, b"abd").unwrap();
        assert_ne!(hash_file(&destination).unwrap(), digest);
    }

    #[test]
    fn refuses_symlinked_destination_directories() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("peak")).unwrap();
            assert!(safe_parent(dir.path(), Path::new("peak/data.mzML")).is_err());
            assert!(!outside.path().join("data.mzML").exists());
        }
    }
}
