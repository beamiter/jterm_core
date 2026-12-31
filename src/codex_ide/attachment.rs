//! In-memory image inputs. Clipboard data never becomes a workspace path,
//! a shell argument, or part of a published conversation snapshot.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{fmt, sync::Arc};

pub const MAX_PASTE_BYTES: usize = 8 * 1024 * 1024;
pub const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment<T = String> {
    File(T),
    Pasted(PastedImage),
}

impl<T> Attachment<T> {
    pub fn paste_into(images: &mut Vec<Self>, image: PastedImage) -> Result<(), String> {
        if images.len() >= super::MAX_ATTACHED_IMAGES {
            return Err("每条消息最多附加 8 张图片".into());
        }
        if images
            .iter()
            .any(|item| matches!(item, Self::Pasted(existing) if existing == &image))
        {
            return Err("这张图片已附加".into());
        }
        PastedImage::check_total(
            images
                .iter()
                .filter_map(|item| match item {
                    Self::Pasted(image) => Some(image),
                    Self::File(_) => None,
                })
                .chain(std::iter::once(&image)),
        )?;
        images.push(Self::Pasted(image));
        Ok(())
    }
}

impl From<String> for Attachment {
    fn from(path: String) -> Self {
        Self::File(path)
    }
}

impl From<&str> for Attachment {
    fn from(path: &str) -> Self {
        Self::File(path.into())
    }
}

impl Attachment {
    pub fn label(&self) -> &str {
        match self {
            Self::File(path) => path,
            Self::Pasted(image) => image.label(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PastedImage {
    pub(super) url: Arc<str>,
    size: usize,
    label: String,
}

impl fmt::Debug for PastedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl PastedImage {
    pub fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn image_mime(bytes: &[u8]) -> Result<&'static str, String> {
        if bytes.len() > MAX_PASTE_BYTES {
            return Err("Clipboard image exceeds 8 MiB".into());
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR")
        {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") && bytes.len() >= 12 {
            "image/jpeg"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else if (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
            && bytes.len() >= 13
        {
            "image/gif"
        } else {
            return Err("Expected a PNG, JPEG, WebP or GIF image".into());
        };
        Ok(mime)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mime = Self::image_mime(bytes)?;
        let mut url = format!("data:{mime};base64,");
        STANDARD.encode_string(bytes, &mut url);
        Ok(Self {
            url: url.into(),
            size: bytes.len(),
            label: format!(
                "剪贴板 · {} · {} KiB",
                mime[6..].to_ascii_uppercase(),
                bytes.len().div_ceil(1024)
            ),
        })
    }

    /// WebView input is untrusted. Never forward an arbitrary URL or MIME.
    pub fn from_data_url(url: &str) -> Result<Self, String> {
        let invalid = "Invalid clipboard image data";
        if url.len() > MAX_PASTE_BYTES.div_ceil(3) * 4 + 32 {
            return Err(invalid.into());
        }
        let (_, encoded) = url.split_once(',').ok_or(invalid)?;
        let bytes = STANDARD.decode(encoded).map_err(|_| invalid)?;
        let image = Self::from_bytes(&bytes)?;
        if image.url.as_ref() != url {
            return Err(invalid.into());
        }
        Ok(image)
    }

    pub fn check_total<'a>(images: impl IntoIterator<Item = &'a Self>) -> Result<(), String> {
        if images.into_iter().map(|i| i.size).sum::<usize>() > MAX_PASTE_BYTES {
            Err("Pasted images exceed 8 MiB in total".into())
        } else {
            Ok(())
        }
    }

    /// Used on a worker by toolkits that expose only text paste events.
    /// Query the MIME list before reading bytes. Preserve mixed text offers.
    #[cfg(target_os = "linux")]
    pub fn read_clipboard() -> Result<Option<Self>, String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty());
        let read = |mime: Option<&str>, limit: usize| -> Result<Vec<u8>, String> {
            let mut command = Command::new("timeout");
            command.args(["-k", "0.2s", "2s"]);
            if wayland {
                command.arg("wl-paste");
                if let Some(mime) = mime {
                    command.args(["--no-newline", "--type", mime]);
                } else {
                    command.arg("--list-types");
                }
            } else {
                command.args([
                    "xclip",
                    "-selection",
                    "clipboard",
                    "-o",
                    "-t",
                    mime.unwrap_or("TARGETS"),
                ]);
            }
            let err = if wayland {
                "Cannot read clipboard (wl-paste)"
            } else {
                "Cannot read clipboard (xclip)"
            };
            let mut child = command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| err)?;
            let mut bytes = Vec::new();
            let result = child
                .stdout
                .take()
                .unwrap()
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes);
            let status = child.wait().map_err(|_| err)?;
            if bytes.len() > limit {
                return Err("Clipboard data is too large (8 MiB per message)".into());
            }
            if !status.success() || result.is_err() {
                return Err(err.into());
            }
            Ok(bytes)
        };
        let types = read(None, 32768)?;
        let offers = String::from_utf8_lossy(&types);
        if offers
            .lines()
            .any(|s| s.starts_with("text/plain") || matches!(s, "UTF8_STRING" | "STRING" | "TEXT"))
        {
            return Ok(None);
        }
        let Some(mime) = IMAGE_MIMES
            .into_iter()
            .find(|mime| offers.lines().any(|s| s == *mime))
        else {
            return Ok(None);
        };
        Self::from_bytes(&read(Some(mime), MAX_PASTE_BYTES)?).map(Some)
    }
}
