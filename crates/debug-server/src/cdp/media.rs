//! Media (screenshots, frame streams and the sound) and Input (the buttons
//! and the touch screen).

use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use nds_debug::png;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming};

use super::{
    Cdp, Reply, Streamed,
    describe::{BUTTONS, DEVICE, PORT, SCREENS, TOUCH},
};
use crate::{
    host::{Frames, Shared},
    proto::{self as cdp, ImageFormat, input_server::Input, media_server::Media},
};

const WIDTH: u32 = 256;
const HEIGHT: u32 = 192;

/// The image format asked for: RGBA8 (the default) or PNG.
fn format(format: i32) -> Result<ImageFormat, Status> {
    match ImageFormat::try_from(format) {
        Ok(ImageFormat::Unspecified | ImageFormat::Rgba8) => Ok(ImageFormat::Rgba8),
        Ok(ImageFormat::Png) => Ok(ImageFormat::Png),
        _ => Err(Status::unimplemented("frames are RGBA8 or PNG here (no JPEG encoder)")),
    }
}

/// Which screens: indexes into [`SCREENS`]; `None` for both composed.
fn screen(id: &str) -> Result<Option<usize>, Status> {
    match id {
        "" => Ok(None),
        id => SCREENS
            .iter()
            .position(|&s| s == id)
            .map(Some)
            .ok_or_else(|| Status::not_found(format!("no screen {id:?} (top, bottom)"))),
    }
}

/// Encodes `0xFFRRGGBB` pixels.
fn encode(pixels: &[u32], height: u32, format: ImageFormat) -> Vec<u8> {
    match format {
        ImageFormat::Png => png::encode(WIDTH as usize, height as usize, pixels),
        _ => {
            pixels.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xFF]).collect()
        }
    }
}

/// A frame of one screen (`Some(index)`) or both composed.
fn frame(frames: &Frames, screen: Option<usize>, format: ImageFormat) -> cdp::Frame {
    let (id, pixels, height) = match screen {
        Some(i) => (SCREENS[i], frames.screens[i].clone(), HEIGHT),
        None => ("", frames.screens.concat(), HEIGHT * 2),
    };
    cdp::Frame {
        screen: id.into(),
        frame: frames.frame,
        emulated_ns: frames.emulated_ns,
        width: WIDTH,
        height,
        format: format.into(),
        data: encode(&pixels, height, format),
        source: "native".into(),
    }
}

/// Counts an open `Frames` stream while it lives.
struct Subscribed(Arc<Shared>);

impl Drop for Subscribed {
    fn drop(&mut self) {
        self.0.frame_subscribers.fetch_sub(1, Ordering::Relaxed);
    }
}

#[tonic::async_trait]
impl Media for Cdp {
    async fn screenshot(&self, request: Request<cdp::ScreenshotRequest>) -> Reply<cdp::Frame> {
        let request = request.into_inner();
        let screen = screen(&request.screen)?;
        let format = format(request.format)?;
        let frames = self
            .host
            .call(|m| {
                let [top, bottom] = m.nds.screens();
                Frames {
                    frame: m.nds.frames(),
                    emulated_ns: nds_debug::emulated_ns(&m.nds),
                    screens: [top.to_vec(), bottom.to_vec()],
                }
            })
            .await?;
        Ok(Response::new(frame(&frames, screen, format)))
    }

    type FramesStream = Streamed<cdp::Frame>;

    async fn frames(&self, request: Request<cdp::FramesRequest>) -> Reply<Self::FramesStream> {
        let request = request.into_inner();
        let screens: Vec<usize> = if request.screens.is_empty() {
            vec![0, 1]
        } else {
            request
                .screens
                .iter()
                .map(|id| {
                    screen(id)?
                        .ok_or_else(|| Status::invalid_argument("name the screens to stream"))
                })
                .collect::<Result<_, _>>()?
        };
        let format = format(request.format)?;
        let interval = (request.max_fps > 0).then(|| Duration::from_secs(1) / request.max_fps);
        self.shared.frame_subscribers.fetch_add(1, Ordering::Relaxed);
        let subscribed = Subscribed(Arc::clone(&self.shared));
        let mut receiver = self.shared.frames.subscribe();
        receiver.mark_changed();
        let stream = async_stream(move |sender| async move {
            let _subscribed = subscribed;
            let mut last: Option<Instant> = None;
            while receiver.changed().await.is_ok() {
                if let (Some(interval), Some(at)) = (interval, last) {
                    let wait = interval.saturating_sub(at.elapsed());
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                }
                let Some(frames) = receiver.borrow_and_update().clone() else { continue };
                last = Some(Instant::now());
                for &i in &screens {
                    if sender.send(Ok(frame(&frames, Some(i), format))).await.is_err() {
                        return;
                    }
                }
            }
        });
        Ok(Response::new(stream))
    }

    type AudioStream = Streamed<cdp::AudioChunk>;

    /// The sound, one chunk per emulated frame (32728 Hz, stereo). A
    /// client that falls behind loses the chunks it missed.
    async fn audio(&self, _: Request<cdp::AudioRequest>) -> Reply<Self::AudioStream> {
        let mut receiver = self.shared.audio.subscribe();
        let stream = async_stream(move |sender| async move {
            loop {
                let audio = match receiver.recv().await {
                    Ok(audio) => audio,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let chunk = cdp::AudioChunk {
                    sample_rate: nds_system::spu::SAMPLE_RATE,
                    channels: 2,
                    pcm: audio.samples.iter().flat_map(|s| s.to_le_bytes()).collect(),
                    frame: audio.frame,
                };
                if sender.send(Ok(chunk)).await.is_err() {
                    return;
                }
            }
        });
        Ok(Response::new(stream))
    }
}

/// A stream fed by `body` through a small channel.
fn async_stream<T, F, Fut>(body: F) -> Streamed<T>
where
    T: Send + 'static,
    F: FnOnce(tokio::sync::mpsc::Sender<Result<T, Status>>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    tokio::spawn(body(sender));
    Box::pin(tokio_stream::wrappers::ReceiverStream::new(receiver))
}

// ── Input ───────────────────────────────────────────────────────────────

fn check_port(port: &str) -> Result<(), Status> {
    match port {
        "" | PORT => Ok(()),
        other => Err(Status::not_found(format!("no input port {other:?} ({PORT})"))),
    }
}

/// Buttons from control values: pressed at 0.5 and over.
fn buttons(controls: &HashMap<String, f64>) -> Result<u32, Status> {
    let mut pressed = 0;
    for (id, &value) in controls {
        let &(_, _, bit) = BUTTONS
            .iter()
            .find(|(b, ..)| b == id)
            .ok_or_else(|| Status::invalid_argument(format!("the DS has no control {id:?}")))?;
        if value >= 0.5 {
            pressed |= bit;
        }
    }
    Ok(pressed)
}

/// The pen from pointer controls: on the bottom screen's pixel when
/// pressed (clamped to the screen), lifted otherwise or when not given.
fn pen(pointers: &HashMap<String, cdp::Pointer>) -> Result<Option<(u8, u8)>, Status> {
    let mut pen = None;
    for (id, pointer) in pointers {
        if id != TOUCH {
            return Err(Status::invalid_argument(format!(
                "the DS's only pointer is {TOUCH:?}, not {id:?}"
            )));
        }
        if !matches!(pointer.screen.as_str(), "" | "bottom") {
            return Err(Status::invalid_argument("only the bottom screen is a touch screen"));
        }
        if pointer.pressed {
            let x = pointer.x.clamp(0.0, 255.0) as u8;
            let y = pointer.y.clamp(0.0, 191.0) as u8;
            pen = Some((x, y));
        }
    }
    Ok(pen)
}

impl Cdp {
    async fn apply_input(&self, request: cdp::SetInputRequest) -> Result<(), Status> {
        check_port(&request.port)?;
        let pressed = buttons(&request.controls)?;
        let pen = pen(&request.pointers)?;
        let frames = request.frames;
        self.host
            .call(move |m| {
                m.input.buttons = pressed;
                m.input.pen = pen;
                m.input.frames = frames;
                m.nds.set_buttons(pressed);
                m.nds.set_touch(pen);
            })
            .await
    }
}

#[tonic::async_trait]
impl Input for Cdp {
    async fn set_device(
        &self,
        request: Request<cdp::SetInputDeviceRequest>,
    ) -> Reply<cdp::SetInputDeviceReply> {
        let request = request.into_inner();
        check_port(&request.port)?;
        if request.device != DEVICE {
            return Err(Status::not_found(format!("the DS's controls are built in ({DEVICE})")));
        }
        Ok(Response::new(cdp::SetInputDeviceReply {}))
    }

    async fn set(&self, request: Request<cdp::SetInputRequest>) -> Reply<cdp::SetInputReply> {
        self.apply_input(request.into_inner()).await?;
        Ok(Response::new(cdp::SetInputReply {}))
    }

    async fn stream(
        &self,
        request: Request<Streaming<cdp::SetInputRequest>>,
    ) -> Reply<cdp::SetInputReply> {
        let mut requests = request.into_inner();
        while let Some(request) = requests.next().await {
            self.apply_input(request?).await?;
        }
        Ok(Response::new(cdp::SetInputReply {}))
    }

    async fn release(
        &self,
        request: Request<cdp::ReleaseInputRequest>,
    ) -> Reply<cdp::ReleaseInputReply> {
        check_port(&request.into_inner().port)?;
        self.host
            .call(|m| {
                m.input = crate::host::HeldInput::default();
                m.nds.set_buttons(0);
                m.nds.set_touch(None);
            })
            .await?;
        Ok(Response::new(cdp::ReleaseInputReply {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_become_buttons() {
        let controls =
            HashMap::from([("a".to_string(), 1.0), ("start".into(), 0.6), ("b".into(), 0.2)]);
        assert_eq!(buttons(&controls).unwrap(), nds_system::keys::A | nds_system::keys::START);
        assert!(buttons(&HashMap::from([("cross".to_string(), 1.0)])).is_err());
    }

    #[test]
    fn frames_compose_and_encode() {
        let frames = Frames {
            frame: 7,
            emulated_ns: 1,
            screens: [vec![0xFF11_2233; 256 * 192], vec![0; 256 * 192]],
        };
        let both = frame(&frames, None, ImageFormat::Rgba8);
        assert_eq!((both.width, both.height, both.data.len()), (256, 384, 256 * 384 * 4));
        assert_eq!(both.data[..4], [0x11, 0x22, 0x33, 0xFF]);
        let bottom = frame(&frames, Some(1), ImageFormat::Png);
        assert_eq!((bottom.screen.as_str(), &bottom.data[1..4]), ("bottom", &b"PNG"[..]));
    }
}
