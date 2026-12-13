use anyhow::{Context, Result, bail};
use crate::nexus::Progress;
use std::fs;
use std::io::Read;
use std::path::Path;

pub fn is_supported(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "zip" | "7z" | "rar"
    )
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Paths of everything inside an archive, without unpacking it.
pub fn list(archive: &Path) -> Result<Vec<String>> {
    Ok(match extension(archive).as_str() {
        "zip" => {
            let zip = zip::ZipArchive::new(fs::File::open(archive)?).context("Couldn't read the zip file")?;
            zip.file_names().map(str::to_string).collect()
        }
        "7z" => {
            let sz = sevenz_rust2::Archive::open(archive).context("Couldn't read the 7z file")?;
            sz.files.iter().map(|f| f.name().to_string()).collect()
        }
        "rar" => {
            let rar = unrar::Archive::new(archive).open_for_listing().context("Couldn't read the RAR file")?;
            rar.flatten().map(|h| h.filename.to_string_lossy().to_string()).collect()
        }
        other => bail!("\"{other}\" files aren't supported. Use a .zip or .7z archive, or a folder."),
    })
}

/// A reader that reports every byte passing through it.
struct Counted<'a, R: ?Sized> {
    inner: &'a mut R,
    progress: Option<&'a Progress>,
}

impl<R: Read + ?Sized> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(p) = self.progress {
            p.add(n as u64);
        }
        Ok(n)
    }
}

/// Unpacks an archive into `dest`. `progress` is told the unpacked size up front and
/// then follows along, so the UI can show how far it's got.
pub fn extract(archive: &Path, dest: &Path, progress: Option<&Progress>) -> Result<()> {
    fs::create_dir_all(dest)?;
    match extension(archive).as_str() {
        "zip" => {
            let file = fs::File::open(archive)?;
            let mut zip = zip::ZipArchive::new(file).context("Couldn't read the zip file")?;
            if let Some(p) = progress {
                p.begin((0..zip.len()).filter_map(|i| zip.by_index_raw(i).ok().map(|f| f.size())).sum());
            }
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).context("Couldn't extract the zip file")?;
                // Entries that would land outside `dest` are skipped.
                let Some(rel) = entry.enclosed_name() else { continue };
                let out = dest.join(rel);
                if entry.is_dir() {
                    fs::create_dir_all(&out)?;
                    continue;
                }
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut file = fs::File::create(&out).with_context(|| format!("Couldn't write {}", out.display()))?;
                std::io::copy(&mut Counted { inner: &mut entry, progress }, &mut file).context("Couldn't extract the zip file")?;
            }
        }
        "7z" => {
            if let Some(p) = progress {
                let sz = sevenz_rust2::Archive::open(archive).context("Couldn't read the 7z file")?;
                p.begin(sz.files.iter().map(|f| f.size()).sum());
            }
            sevenz_rust2::decompress_file_with_extract_fn(archive, dest, |entry, reader, path| {
                sevenz_rust2::default_entry_extract_fn(entry, &mut Counted { inner: reader, progress }, path)
            })
            .context("Couldn't extract the 7z file")?;
        }
        "rar" => {
            if let Some(p) = progress {
                let listing = unrar::Archive::new(archive).open_for_listing().context("Couldn't read the RAR file")?;
                p.begin(listing.flatten().map(|h| h.unpacked_size).sum());
            }
            let mut rar = unrar::Archive::new(archive)
                .open_for_processing()
                .context("Couldn't read the RAR file")?;
            while let Some(header) = rar.read_header().context("Couldn't read the RAR file")? {
                let size = header.entry().unpacked_size;
                rar = if header.entry().is_file() {
                    header.extract_with_base(dest).context("Couldn't extract the RAR file")?
                } else {
                    header.skip().context("Couldn't extract the RAR file")?
                };
                // RAR hands files over whole, so the count moves a file at a time.
                if let Some(p) = progress {
                    p.add(size);
                }
            }
        }
        other => bail!("\"{other}\" files aren't supported. Use a .zip or .7z archive, or a folder."),
    }
    Ok(())
}
