use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    path::{Path, PathBuf},
};

#[cfg(any(windows, target_os = "macos", test))]
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage,
    codecs::png::PngEncoder,
};

#[cfg(any(windows, target_os = "macos", test))]
const PNG_LIMIT: usize = 32 * 1024 * 1024;
#[cfg(any(windows, target_os = "macos", test))]
const MAX_PIXELS: u64 = 32 * 1024 * 1024;

#[cfg(any(windows, target_os = "macos"))]
pub(crate) type PixelDigest = [u8; 32];

#[cfg(windows)]
pub(crate) fn clipboard_sequence() -> Option<u64> {
    // SAFETY: the Win32 call reads the clipboard sequence and takes no arguments.
    let sequence =
        unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    (sequence != 0).then_some(u64::from(sequence))
}

#[cfg(target_os = "macos")]
pub(crate) fn clipboard_sequence() -> Option<u64> {
    unsafe extern "C" {
        fn rl_clipboard_sequence() -> u64;
    }
    // SAFETY: the native function reads the general pasteboard's change count.
    Some(unsafe { rl_clipboard_sequence() })
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) enum ClipboardImage {
    Empty,
    Unchanged,
    New(Vec<u8>, PixelDigest),
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn read_png(previous: Option<PixelDigest>) -> Result<(Option<u64>, ClipboardImage)> {
    let mut clipboard = arboard::Clipboard::new()?;
    let image = clipboard.get_image();
    // Reading a delayed-render format on Windows can itself advance the sequence.
    let sequence = clipboard_sequence();
    let image = match image {
        Ok(image) => {
            check_dimensions(u32::try_from(image.width)?, u32::try_from(image.height)?)?;
            let digest = pixel_digest(image.width, image.height, &image.bytes);
            if previous == Some(digest) {
                ClipboardImage::Unchanged
            } else {
                let png = encode_png(image.width, image.height, &image.bytes)?;
                ClipboardImage::New(png, digest)
            }
        }
        Err(arboard::Error::ContentNotAvailable) => ClipboardImage::Empty,
        Err(error) => return Err(error.into()),
    };
    Ok((sequence, image))
}

#[cfg(any(windows, target_os = "macos", test))]
fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>> {
    let width = u32::try_from(width)?;
    let height = u32::try_from(height)?;
    check_dimensions(width, height)?;
    ensure!(
        rgba.len() as u64 == u64::from(width) * u64::from(height) * 4,
        "Invalid clipboard pixel buffer"
    );
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(
        rgba,
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    ensure!(bytes.len() <= PNG_LIMIT, "Clipboard PNG exceeds 32 MiB");
    Ok(bytes)
}

#[cfg(any(windows, target_os = "macos", test))]
fn check_dimensions(width: u32, height: u32) -> Result<()> {
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Clipboard PNG dimensions exceed the supported size"
    );
    Ok(())
}

#[cfg(any(windows, target_os = "macos", test))]
fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
    ensure!(bytes.len() <= PNG_LIMIT, "Clipboard PNG exceeds 32 MiB");
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height)?;
    Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
}

#[cfg(any(windows, target_os = "macos"))]
fn pixel_digest(width: usize, height: usize, rgba: &[u8]) -> PixelDigest {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update((width as u64).to_le_bytes());
    digest.update((height as u64).to_le_bytes());
    digest.update(rgba);
    digest.finalize().into()
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn write_png(
    bytes: &[u8],
    should_apply: impl FnOnce() -> bool,
) -> Result<Option<PixelDigest>> {
    let image = decode_png(bytes)?;
    let width = image.width() as usize;
    let height = image.height() as usize;
    let digest = pixel_digest(width, height, image.as_raw());
    let mut clipboard = arboard::Clipboard::new()?;
    if !should_apply() {
        return Ok(None);
    }
    clipboard.set_image(arboard::ImageData {
        width,
        height,
        bytes: std::borrow::Cow::Owned(image.into_raw()),
    })?;
    Ok(Some(digest))
}

/// A file dialog that is open: the chosen path once the user answers, none when cancelled.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) type PickedFile =
    std::pin::Pin<Box<dyn std::future::Future<Output = Option<PathBuf>> + Send>>;

/// Opens the system file picker without waiting for it: on Windows it runs on a thread of its
/// own, on macOS it is a sheet of the stream window, and the stream keeps playing meanwhile.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn pick_upload_file(window: &sdl2::video::Window) -> PickedFile {
    let picked = rfd::AsyncFileDialog::new()
        .set_parent(window)
        .set_title(crate::tr("Отправить файл на хост"))
        .pick_file();
    Box::pin(async move { picked.await.map(|file| file.path().to_path_buf()) })
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn pick_download_file(
    window: &sdl2::video::Window,
    display_name: &str,
    file_name: &str,
) -> PickedFile {
    let title = crate::tr(&format!("Сохранить файл с хоста «{display_name}»"));
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_parent(window)
        .set_title(title)
        .set_file_name(file_name);
    if let Some(downloads) = dirs::download_dir() {
        dialog = dialog.set_directory(downloads);
    }
    let picked = dialog.save_file();
    Box::pin(async move { picked.await.map(|file| file.path().to_path_buf()) })
}

/// Publish a completed download. The destination is the receiver's choice from the native
/// picker; `replace` is set when that picker already confirmed replacing an existing file,
/// otherwise a file that appeared meanwhile is never clobbered.
pub(crate) fn save_download(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<()>,
    should_continue: impl FnOnce() -> bool,
    replace: bool,
) -> Result<PathBuf> {
    let directory = path.parent().context("Missing directory for download")?;
    ensure!(
        path.file_name().is_some() && !directory.as_os_str().is_empty(),
        "Invalid download destination"
    );
    let mut temp = tempfile::Builder::new()
        .prefix(".rustylight-download-")
        .tempfile_in(directory)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    #[cfg(any(windows, target_os = "macos"))]
    if let Err(error) = mark_as_download(temp.path()) {
        // FAT32 and exFAT drives have no room for the mark; the file is saved anyway.
        eprintln!("Download not marked as coming from another computer: {error:#}");
    }
    ensure!(should_continue(), "Clipboard transfer is no longer active");
    if replace {
        temp.persist(path)
            .context("Could not publish the download")?;
    } else {
        temp.persist_noclobber(path)
            .context("Could not publish the download")?;
    }
    Ok(path.to_owned())
}

/// Gatekeeper's mark for files that came from elsewhere, as a browser sets it.
#[cfg(target_os = "macos")]
fn mark_as_download(path: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn setxattr(
            path: *const std::ffi::c_char,
            name: *const std::ffi::c_char,
            value: *const std::ffi::c_void,
            size: usize,
            position: u32,
            options: i32,
        ) -> i32;
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let value = format!("0081;{seconds:08x};Rustylight;");
    // SAFETY: Both names are nul-terminated and the value is borrowed for the call only.
    let status = unsafe {
        setxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    ensure!(status == 0, "{}", std::io::Error::last_os_error());
    Ok(())
}

#[cfg(windows)]
fn mark_as_download(path: &Path) -> Result<()> {
    use std::io::Write;
    let mut stream = path.as_os_str().to_os_string();
    stream.push(":Zone.Identifier:$DATA");
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .open(stream)
        .context("Could not add Mark-of-the-Web to the download")?;
    file.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decodes_only_bounded_png() -> Result<()> {
        let pixels = [30, 20, 10, 255, 255, 255, 255, 120];
        let bytes = encode_png(2, 1, &pixels)?;
        assert_eq!(decode_png(&bytes)?.into_raw(), pixels);
        assert!(decode_png(b"some text").is_err());
        assert!(encode_png(2, 1, &pixels[..4]).is_err());
        assert!(check_dimensions(8192, 8192).is_err());
        Ok(())
    }

    #[test]
    fn only_publishes_completed_downloads_and_preserves_existing_destination() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("chosen-file.bin");
        assert!(
            save_download(
                &path,
                |file| {
                    file.write_all(b"partial")?;
                    anyhow::bail!("session ended")
                },
                || true,
                false,
            )
            .is_err()
        );
        assert!(
            save_download(
                &path,
                |file| Ok(file.write_all(b"discard")?),
                || false,
                false
            )
            .is_err()
        );
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        assert_eq!(
            save_download(
                &path,
                |file| Ok(file.write_all(b"complete")?),
                || true,
                false
            )?,
            path
        );
        assert!(
            save_download(
                &path,
                |file| Ok(file.write_all(b"overwrite")?),
                || true,
                false
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path)?, b"complete");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        #[cfg(windows)]
        assert_eq!(
            std::fs::read(path.with_file_name("chosen-file.bin:Zone.Identifier"))?,
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
        // Confirmed in the save dialog: the chosen file is replaced.
        save_download(
            &path,
            |file| Ok(file.write_all(b"replaced")?),
            || true,
            true,
        )?;
        assert_eq!(std::fs::read(&path)?, b"replaced");
        Ok(())
    }
}
