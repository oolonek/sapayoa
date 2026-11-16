# sapayoa technical guide

[Back to the sapayoa overview](README.md).

## Fetch a dataset by DOI

The DOI [10.25345/C55T3GD90](https://doi.org/10.25345/C55T3GD90) resolves to the public MassIVE dataset `MSV000102993` (`GNPS_dbgi_msdata_snapshot_20260806`). Its current listing contains 10,282 files totaling approximately **367 GB**. The CLI requires an explicit size decision:

Choose an output directory on a data volume outside this crate and decide whether
to fetch the entire listing before running `--all`. From the `sapayoa` crate:

```sh
DATA_DIR=/path/to/your/external/data
cargo run --release -- fetch 10.25345/C55T3GD90 "$DATA_DIR/sapayoa/MSV000102993" --all --jobs 2
```

The interactive progress bar shows bytes and file count. Add `--verbose` to print per-file receipts; use `--max-files N` instead of `--all` for a bounded run. MassIVE transfers default to one FTPS session; `--jobs 2` opts into two independent sessions (the current maximum). If a previous transfer is still running, stop it **before** restarting with this command; never run two sapayoa processes against the same output directory. Interrupted runs verify completed files and continue, including files recorded by earlier HTTPS and single-session FTPS versions. Zenodo remains single-stream and does not accept `--jobs 2`.

Keep this large dataset on an external data volume, **not inside the `sapayoa` crate**. For workstation-specific locations and commands, see the ignored `LOCAL.md` if you have one.

Files retain their source-relative paths below the output directory. `sapayoa-manifest.jsonl` records each completed file's DOI, accession, dataset version/release label, source URL, byte count, local SHA-256, and source-provided checksum when available. Rerunning the same command verifies recorded files and downloads any remaining files; an untracked destination, modified recorded file, or changed listed size/version/checksum stops rather than silently replacing local data. Transfers stream to temporary sibling files, verify listed sizes and source checksums where available, and publish only complete files.

The inventory and dataset title come from MassIVE's HTTPS public listing; **file content comes from its [documented preferred FTP download method](https://ccms-ucsd.github.io/MassIVEDocumentation/download_data/) at `massive-ftp.ucsd.edu` with [explicit TLS](https://ccms-ucsd.github.io/MassIVEDocumentation/upload_data/)**, not the rate-limited `DownloadResultFile` endpoint. For this dataset the HTTPS inventory's virtual `ccms_peak/peak/...` paths are accessible on FTP as `peak/peak/...`: FTP lists `ccms_peak` as a file, not a directory. sapayoa preserves the inventory-relative **local** path but logs the actual FTP source path. Receipt URLs use `ftp://` because explicit FTPS upgrades that protocol after connecting; the implementation requires TLS on control and data connections. The dataset title is a **label, not an immutable revision**, and MassIVE's listing does not publish file checksums: SHA-256 proves local file identity on subsequent runs, not equality to an upstream-provided digest. Public access and the site's HTML listing format are external dependencies. The full dataset has **not** been downloaded by default.

For T003, a controlled eight-file MassIVE sample (2,000,204 bytes) took 24.21 seconds with one FTPS session versus 19.06 seconds with two; both include about 10.36 seconds of fixed inventory lookup. This small-file speedup does not predict throughput for the remaining large files or guarantee the public server will allow sustained concurrent sessions. Keep the default of one if the server refuses a second connection or becomes overloaded.

### Zenodo

The concept DOI [10.5281/zenodo.10018264](https://doi.org/10.5281/zenodo.10018264) currently resolves to record `10018590` (version `0.2`, one 51.7 MB ZIP):

```sh
cargo run --release -- fetch 10.5281/zenodo.10018264 "$DATA_DIR/sapayoa/zenodo-10018590" --all
```

sapayoa uses [zenodo-rs](https://github.com/LucaCappelletti94/zenodo-rs) for anonymous DOI resolution, typed record metadata, and streaming downloads. Zenodo's public records API supplies file URLs, byte counts, and MD5 checksums. sapayoa verifies the published MD5 and logs both that checksum and its own SHA-256. The concept DOI may resolve to a newer record later; a different resolved record is rejected when rerunning into an earlier version's directory. A version-specific Zenodo DOI is also accepted. The ZIP is stored as published, not extracted. Keep datasets in separate output directories.
