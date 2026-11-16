//! MassIVE's public file listing and bulk FTPS access.
use crate::{
    Download, Inventory as DatasetInventory, RemoteFile, safe_relative_path, store_response,
};
use indicatif::ProgressBar;
use reqwest::blocking::Client;
use serde::Deserialize;
use std::path::Path;
use std::time::Instant;
use suppaftp::native_tls::TlsConnector;
use suppaftp::types::FileType;
use suppaftp::{NativeTlsConnector, NativeTlsFtpStream};
use url::Url;

pub(crate) const ACCESSION: &str = "MSV000102993";
pub(crate) const DOI: &str = "10.25345/C55T3GD90";
const BASE: &str = "https://massive.ucsd.edu/ProteoSAFe/";
const FTP_HOST: &str = "massive-ftp.ucsd.edu";

#[derive(Deserialize)]
struct Listing {
    row_data: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    file_descriptor: String,
    size: u64,
    #[serde(rename = "type")]
    kind: String,
}

/// Resolve the current task ID rather than pinning the submission's workflow ID.
pub(crate) fn list(
    client: &Client,
    last_request: &mut Option<Instant>,
) -> Result<DatasetInventory, Box<dyn std::error::Error>> {
    let summary = crate::request_with_pacing(
        client,
        &Url::parse(&format!("{BASE}dataset.jsp?accession={ACCESSION}"))?,
        last_request,
    )?
    .text()?;
    let marker = "dataset_files.jsp?task=";
    let task = summary
        .split_once(marker)
        .ok_or("dataset page has no file listing link")?
        .1
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect::<String>();
    if task.len() != 32 {
        return Err("dataset page has an invalid task ID".into());
    }
    let page = crate::request_with_pacing(
        client,
        &Url::parse(&format!("{BASE}dataset_files.jsp?task={task}"))?,
        last_request,
    )?
    .text()?;
    let files = parse_listing(&page)?;
    let metadata: serde_json::Value = serde_json::from_str(
        &crate::request_with_pacing(
            client,
            &Url::parse(&format!("{BASE}proxi/v0.1/datasets/{ACCESSION}"))?,
            last_request,
        )?
        .text()?,
    )?;
    let version = metadata["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("MassIVE metadata has no dataset title/version")?
        .to_owned();
    Ok(DatasetInventory {
        doi: DOI.to_owned(),
        accession: ACCESSION.to_owned(),
        version,
        files,
    })
}

fn parse_listing(page: &str) -> Result<Vec<RemoteFile>, Box<dyn std::error::Error>> {
    let json = page
        .split_once("var dataset_files = ")
        .ok_or("MassIVE file listing is missing")?
        .1;
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let inventory = Listing::deserialize(&mut deserializer)?;
    if inventory.row_data.is_empty() {
        return Err("MassIVE returned an empty file listing".into());
    }
    inventory
        .row_data
        .into_iter()
        .filter(|row| row.kind == "File")
        .map(|row| {
            let prefix = format!("f.{ACCESSION}/");
            let relative = row
                .file_descriptor
                .strip_prefix(&prefix)
                .ok_or("file descriptor belongs to a different dataset")?;
            let path = safe_relative_path(relative)?;
            // `ccms_peak` is a file in this dataset's FTP root; its listed peak
            // files are accessible through the real `peak` directory instead.
            let source_path = relative
                .strip_prefix("ccms_peak/")
                .map(|suffix| Path::new("peak").join(suffix));
            Ok(RemoteFile {
                path,
                size: row.size,
                download: Download::Ftps { source_path },
                md5: None,
            })
        })
        .collect()
}

/// Use MassIVE's current official FTP host with explicit TLS on both channels.
pub(crate) fn connect_ftps() -> Result<NativeTlsFtpStream, Box<dyn std::error::Error>> {
    let ftp = NativeTlsFtpStream::connect((FTP_HOST, 21))?;
    let mut ftp = ftp.into_secure(NativeTlsConnector::from(TlsConnector::new()?), FTP_HOST)?;
    ftp.login("anonymous", "sapayoa@example.invalid")?;
    ftp.transfer_type(FileType::Binary)?;
    ftp.cwd(&format!("/v14/{ACCESSION}"))?;
    Ok(ftp)
}

pub(crate) fn source_path(remote: &RemoteFile) -> &Path {
    match &remote.download {
        Download::Ftps { source_path } => source_path.as_deref().unwrap_or(&remote.path),
        Download::Zenodo { .. } => unreachable!("MassIVE source path requires FTPS"),
    }
}

/// A session owns at most one data stream at a time; finish it before reuse.
pub(crate) fn download(
    session: &mut NativeTlsFtpStream,
    remote: &RemoteFile,
    target: &Path,
    progress: &ProgressBar,
) -> Result<String, Box<dyn std::error::Error>> {
    let source = source_path(remote)
        .to_str()
        .ok_or("MassIVE FTP path is not UTF-8")?;
    let stream = session.retr_as_stream(source).map_err(|error| {
        format!(
            "FTPS {source} (listed as {}): {error}",
            remote.path.display()
        )
    })?;
    store_response(stream, target, remote.size, progress, |stream| {
        stream.finish()?;
        Ok(())
    })
    .map_err(|error| {
        format!(
            "FTPS {source} (listed as {}): {error}",
            remote.path.display()
        )
        .into()
    })
}

pub(crate) fn ftps_url(path: &Path) -> Url {
    let mut url = Url::parse(&format!("ftp://{FTP_HOST}/v14/{ACCESSION}/")).expect("static URL");
    url.path_segments_mut()
        .expect("FTP base URL")
        .pop_if_empty()
        .extend(
            path.iter()
                .map(|segment| segment.to_str().expect("validated UTF-8")),
        );
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listing_and_rejects_escape_paths() {
        let page = r#"<script>var dataset_files = {"row_data":[{"file_descriptor":"f.MSV000102993/peak/a file.mzML","size":3,"type":"File"},{"file_descriptor":"d.MSV000102993/peak","size":0,"type":"Directory"}]};</script>"#;
        let rows = parse_listing(page).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, Path::new("peak/a file.mzML"));
        assert_eq!(rows[0].size, 3);
        assert_eq!(
            ftps_url(&rows[0].path).as_str(),
            "ftp://massive-ftp.ucsd.edu/v14/MSV000102993/peak/a%20file.mzML"
        );
        let bad = page.replace("peak/a file.mzML", "peak/../../escape");
        assert!(parse_listing(&bad).is_err());
    }

    #[test]
    fn virtual_ccms_peak_files_use_the_reachable_ftp_path() {
        let page = r#"<script>var dataset_files = {"row_data":[{"file_descriptor":"f.MSV000102993/ccms_peak/peak/example.mzML","size":3,"type":"File"}]};</script>"#;
        let rows = parse_listing(page).unwrap();
        assert_eq!(rows[0].path, Path::new("ccms_peak/peak/example.mzML"));
        assert_eq!(
            ftps_url(source_path(&rows[0])).as_str(),
            "ftp://massive-ftp.ucsd.edu/v14/MSV000102993/peak/peak/example.mzML"
        );
    }
}
