//! Reserve each clipboard read's place in the GTK input stream. Only keyboard
//! and IME events wait here. Protocol replies still use the normal PTY writer.
use super::{read_native_clipboard, Pty, TerminalPane};
use gtk4::{gdk, glib, prelude::*};
use jterm_engine::terminal::MAX_STREAMED_PASTE_BYTES;
use std::{rc::Rc, time::Duration};

const MAX_READS: usize = 8;
const MAX_STEPS: usize = 512;
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const FULL: &str = "Clipboard input queue full. Pending input was cancelled.";

type Delivery<P> = Box<dyn FnOnce(&TerminalPane<P>) -> Result<(), String>>;
type Upload = Box<dyn FnOnce(&[u8]) -> Result<String, String> + Send>;
pub(super) type ImageUpload = Box<dyn Fn() -> Option<(Upload, Box<dyn Fn() -> bool>)>>;
type Clipboard = Result<Option<String>, String>;

pub(super) enum Step<P: Pty> {
    Reading(u64, glib::JoinHandle<()>),
    Ready(Clipboard),
    Image(Delivery<P>),
    Key { release: bool, deliver: Delivery<P> },
}

fn image_only(formats: &gdk::ContentFormats) -> bool {
    // A copied GTK texture may only advertise a GType. Prefer the normal
    // paste path when a source also offers text, a URI list or file data.
    if formats.contains_type(String::static_type())
        || formats.contains_type(gdk::FileList::static_type())
    {
        return false;
    }
    // GTK offers icon and WebP aliases such as text/ico and audio/x-riff
    // even for a single locally copied PNG.
    let types = formats.mime_types();
    let texture = formats
        .types()
        .iter()
        .any(|ty| ty.is_a(gdk::Texture::static_type()));
    (texture || types.iter().any(|mime| mime.starts_with("image/")))
        && types.iter().all(|mime| {
            mime.starts_with("image/")
                || (texture
                    && matches!(
                        mime.as_str(),
                        "application/ico" | "text/ico" | "audio/x-riff"
                    ))
        })
}

impl<P: Pty> TerminalPane<P> {
    /// The host supplies the process identity and the blocking upload.
    /// GTK owns clipboard negotiation, cancellation and ordered admission.
    pub fn set_image_upload<T: Clone + Eq + Send + 'static>(
        &self,
        observe: impl Fn() -> Option<T> + 'static,
        upload: fn(&T, &[u8]) -> Result<String, String>,
    ) {
        let observe = Rc::new(observe);
        let _ = self.image_upload.set(Box::new(move || {
            let target = observe()?;
            let worker = target.clone();
            let observe = observe.clone();
            Some((
                Box::new(move |bytes| upload(&worker, bytes)),
                Box::new(move || observe().as_ref() == Some(&target)),
            ))
        }));
    }

    pub fn paste_image_if_available(self: &Rc<Self>) -> bool {
        self.try_image_paste(false)
    }

    pub(super) fn try_image_paste(self: &Rc<Self>, physical: bool) -> bool {
        if self.exited.get()
            || !self.view_attached.get()
            || !self.input_focused.get()
            || !image_only(&self.view.widget.clipboard().formats())
        {
            return false;
        }
        let Ok(Some(context)) =
            self.inspect(|term| term.codex_state().map(|_| term.keyboard_report_state()))
        else {
            return false;
        };
        if let Some((upload, current)) = self.image_upload.get().and_then(|observe| observe()) {
            if !self
                .inspect(|t| t.bracketed_paste_active())
                .unwrap_or(false)
            {
                self.reject_paste("SSH image paste requires bracketed paste");
                return true;
            }
            let Some(ticket) = self.reserve_read() else {
                return true;
            };
            let clipboard = self.view.widget.clipboard();
            let weak = Rc::downgrade(self);
            let task = glib::MainContext::default().spawn_local(async move {
                let result = async {
                    let bytes = glib::future_with_timeout(
                        READ_TIMEOUT,
                        super::read_clipboard_bytes(
                            &clipboard,
                            &["image/png", "image/jpeg", "image/webp", "image/gif"],
                            8 * 1024 * 1024,
                        ),
                    )
                    .await
                    .map_err(|_| "Clipboard image read timed out")??;
                    if !current() {
                        return Err("SSH image paste target changed".to_string());
                    }
                    gtk4::gio::spawn_blocking(move || upload(&bytes))
                        .await
                        .map_err(|_| "SSH image worker stopped")?
                }
                .await;
                let Some(session) = weak.upgrade() else {
                    return;
                };
                let step = Step::Image(Box::new(move |pane| {
                    let path = result?;
                    if !current() {
                        return Err("SSH image paste target changed".into());
                    }
                    pane.submit_input(|term| {
                        if term.codex_state().is_none()
                            || !term.bracketed_paste_active()
                            || term.keyboard_report_state() != context
                        {
                            return Err("SSH image paste target changed".into());
                        }
                        term.encode_paste(&path)
                    })?;
                    Ok(())
                }));
                if session.finish_read(ticket, step) {
                    session.drain_pastes();
                }
            });
            self.paste_queue
                .borrow_mut()
                .push_back(Step::Reading(ticket, task));
            return true;
        }
        // A local physical chord keeps its native press and release.
        if physical {
            return false;
        }
        self.dispatch_key(false, move |pane| {
            // A previous paste may have held input until a screen change.
            if !image_only(&pane.view.widget.clipboard().formats()) {
                return Err("clipboard image changed".into());
            }
            pane.submit_input(|term| {
                if term.codex_state().is_none() || term.keyboard_report_state() != context {
                    return Err("terminal image paste target changed".into());
                }
                Ok(jterm_engine::input::codex_image_paste(context.0))
            })?;
            Ok(())
        });
        true
    }

    pub fn paste(self: &Rc<Self>) {
        if self.exited.get() || !self.view_attached.get() || !self.input_focused.get() {
            return;
        }
        if self.paste_image_if_available() {
            return;
        }
        let Some(ticket) = self.reserve_read() else {
            return;
        };
        #[cfg(target_os = "linux")]
        let attachment = self.view_attachment().ok();
        let session = Rc::downgrade(self);
        let clipboard = self.view.widget.clipboard();
        let bounded = self.pty().is_none();
        let task = glib::MainContext::default().spawn_local(async move {
            let read = async {
                if bounded {
                    read_native_clipboard(&clipboard).await
                } else {
                    let text = clipboard
                        .read_text_future()
                        .await
                        .map_err(|e| e.to_string())?;
                    if text
                        .as_ref()
                        .is_some_and(|s| s.len() > MAX_STREAMED_PASTE_BYTES)
                    {
                        return Err("clipboard paste byte limit".into());
                    }
                    Ok(text.map(String::from))
                }
            };
            let result = glib::future_with_timeout(READ_TIMEOUT, read)
                .await
                .unwrap_or_else(|_| Err("clipboard read timed out".into()));
            let Some(session) = session.upgrade() else {
                return;
            };
            if !session.finish_read(ticket, Step::Ready(result)) {
                return;
            }
            #[cfg(target_os = "linux")]
            if session.view_attachment().ok() != attachment {
                session.cancel_pastes();
                return;
            }
            session.drain_pastes();
        });
        self.paste_queue
            .borrow_mut()
            .push_back(Step::Reading(ticket, task));
    }

    fn reserve_read(&self) -> Option<u64> {
        let full = {
            let queue = self.paste_queue.borrow();
            queue.len() >= MAX_STEPS
                || queue
                    .iter()
                    .filter(|step| !matches!(step, Step::Key { .. }))
                    .count()
                    >= MAX_READS
        };
        if full {
            self.reject_paste(FULL);
            return None;
        }
        let ticket = self.paste_revision.get().wrapping_add(1);
        self.paste_revision.set(ticket);
        Some(ticket)
    }

    fn finish_read(&self, ticket: u64, result: Step<P>) -> bool {
        let mut queue = self.paste_queue.borrow_mut();
        let Some(slot) = queue
            .iter_mut()
            .find(|step| matches!(step, Step::Reading(id, _) if *id == ticket))
        else {
            return false;
        };
        *slot = result;
        true
    }

    pub(super) fn cancel_pastes(&self) {
        let pending = self.paste_queue.take();
        for step in pending {
            if let Step::Reading(_, task) = step {
                task.abort();
            }
        }
    }

    pub(super) fn reject_paste(&self, reason: &str) {
        // A failed paste must never submit a waiting Enter. Release handlers
        // only emit reports for keys already admitted by this pane.
        let pending = self.paste_queue.take();
        for step in pending {
            match step {
                Step::Reading(_, task) => task.abort(),
                Step::Key {
                    release: true,
                    deliver,
                } if self.accepts_ime() => {
                    let _ = deliver(self);
                }
                _ => {}
            }
        }
        self.report(reason);
    }

    pub(super) fn keyboard_input(
        &self,
        release: bool,
        deliver: impl FnOnce(&Self) -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        let mut queue = self.paste_queue.borrow_mut();
        if !queue.is_empty() && queue.len() < MAX_STEPS {
            queue.push_back(Step::Key {
                release,
                deliver: Box::new(deliver),
            });
            return Ok(());
        }
        let full = !queue.is_empty();
        drop(queue);
        if full {
            self.reject_paste(FULL);
            if !release {
                return Err(FULL.into());
            }
        }
        deliver(self)
    }

    pub(super) fn dispatch_key(
        &self,
        release: bool,
        deliver: impl FnOnce(&Self) -> Result<(), String> + 'static,
    ) {
        if let Err(error) = self.keyboard_input(release, deliver) {
            self.report(&format!("Terminal input rejected: {error}"));
        }
    }

    fn drain_pastes(&self) {
        loop {
            if !self.accepts_ime() || !self.input_focused.get() {
                self.cancel_pastes();
                return;
            }
            // Release the borrow before any call into GTK or the PTY.
            let step = {
                let mut queue = self.paste_queue.borrow_mut();
                if matches!(queue.front(), None | Some(Step::Reading(..))) {
                    return;
                }
                queue.pop_front().unwrap()
            };
            let result = match step {
                Step::Reading(..) => unreachable!(),
                Step::Ready(Ok(Some(text))) => self.deliver_paste(&text),
                Step::Ready(Ok(None)) => Err("clipboard has no text".into()),
                Step::Ready(Err(error)) => Err(error),
                Step::Image(deliver) | Step::Key { deliver, .. } => deliver(self),
            };
            if let Err(error) = result {
                self.reject_paste(&format!("Terminal paste rejected: {error}"));
                return;
            }
        }
    }

    fn deliver_paste(&self, text: &str) -> Result<(), String> {
        // Bracket markers alone would otherwise count as admitted input
        // and release a queued Enter even though there was nothing to paste.
        if text.is_empty() {
            return Err("empty clipboard input".into());
        }
        #[cfg(target_os = "linux")]
        if let Some(owner) = self.runtime() {
            if !owner.paste(text)? {
                return Err("empty clipboard input".into());
            }
            self.input_admitted();
            return Ok(());
        }
        if !self.submit_input(|terminal| {
            let mut bytes = terminal.encode_paste(text)?;
            if !terminal.bracketed_paste_active() {
                if let Some(end) = bytes.iter().position(|byte| *byte == b'\r') {
                    bytes.truncate(end);
                }
            }
            Ok(bytes)
        })? {
            return Err("empty clipboard input".into());
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires a private GTK display"]
fn image_only_requires_an_unambiguous_clipboard_offer() {
    gtk4::init().unwrap();
    let offer = |types: &[&str]| image_only(&gdk::ContentFormats::new(types));
    assert!(offer(&["image/png"]));
    assert!(offer(&["image/png", "image/jpeg"]));
    assert!(!offer(&[]));
    assert!(!offer(&["text/plain"]));
    assert!(!offer(&["image/png", "text/plain;charset=utf-8"]));
    assert!(!offer(&["image/png", "text/uri-list"]));
}
