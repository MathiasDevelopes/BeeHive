//! The macro's eyes: screen regions of the account's desktop, without a process per picture.
//!
//! Before this, every picture the macro took started grim, which connected to
//! the desktop, captured, encoded a PPM and exited, and the macro then parsed
//! it. This server keeps one desktop connection and one shared-memory buffer
//! per client and sends the raw pixels over a Unix socket.
//!
//! Protocol, one line per request on the socket given as the first argument:
//!   -> `x y w h\n`                      (desktop coordinates)
//!   <- `ok <dx> <dy> <w> <h> <stride> <format> <yinvert>\n` then stride*h bytes
//!      (the part on the screen: it starts at dx,dy inside the region asked for)
//!   <- `err <reason>\n`
//! `format` is the `wl_shm` format (0 = ARGB8888, 1 = XRGB8888: BGRA in memory).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};

use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

#[derive(Default)]
struct State {
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    output_size: (i32, i32),
    screencopy: Option<ZwlrScreencopyManagerV1>,
    frame: Frame,
}

/// What the desktop said a captured region looks like in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    format: u32,
    width: u32,
    height: u32,
    stride: u32,
}

/// What the desktop has told us about the picture being taken.
#[derive(Default, Clone, Copy)]
struct Frame {
    format: Option<Layout>,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_shm" => s.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_output" if s.output.is_none() => s.output = Some(registry.bind(name, 1, qh, ())),
                "zwlr_screencopy_manager_v1" => s.screencopy = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer { format: WEnum::Value(f), width, height, stride } => {
                s.frame.format = Some(Layout { format: f as u32, width, height, stride });
            }
            Event::Flags { flags: WEnum::Value(f) } => {
                s.frame.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            Event::Ready { .. } => s.frame.ready = true,
            Event::Buffer { .. } | Event::Failed => s.frame.failed = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_shm::WlShm);
impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Mode { flags: WEnum::Value(f), width, height, .. } = event
            && f.contains(wl_output::Mode::Current)
        {
            s.output_size = (width, height);
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(State: wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(State: ZwlrScreencopyManagerV1);

/// One desktop connection and one buffer, reused for every picture a client asks for.
struct Capturer {
    queue: EventQueue<State>,
    state: State,
    file: File,
    pool: wl_shm_pool::WlShmPool,
    pool_size: u64,
    buffer: Option<(wl_buffer::WlBuffer, Layout)>,
    output: wl_output::WlOutput,
    screencopy: ZwlrScreencopyManagerV1,
}

impl Capturer {
    fn new() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland desktop: {e}"))?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        let shm = state.shm.clone().ok_or("the desktop offers no shared memory")?;
        let screencopy = state.screencopy.clone().ok_or("the desktop does not allow screen capture")?;
        let output = state.output.clone().ok_or("the desktop has no screen")?;
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?; // the screen's size
        let file = tempfile().map_err(|e| format!("no file for the pixels: {e}"))?;
        let pool_size = 4096;
        file.set_len(pool_size).map_err(|e| e.to_string())?;
        let pool = shm.create_pool(file.as_fd(), to_i32(pool_size)?, &qh, ());
        Ok(Capturer { queue, state, file, pool, pool_size, buffer: None, output, screencopy })
    }

    /// Captures a region into the shared buffer and returns its layout and whether it is upside down.
    fn capture(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<(Layout, bool), String> {
        let qh = self.queue.handle();
        self.state.frame = Frame::default();
        let frame = self.screencopy.capture_output_region(0, &self.output, x, y, w, h, &qh, ());
        while self.state.frame.format.is_none() && !self.state.frame.failed {
            self.queue.blocking_dispatch(&mut self.state).map_err(|e| e.to_string())?;
        }
        let Some(desc) = self.state.frame.format else {
            frame.destroy();
            return Err("the desktop refused the capture".into());
        };
        let buffer = self.buffer_for(desc, &qh)?;
        frame.copy(&buffer);
        while !self.state.frame.ready && !self.state.frame.failed {
            self.queue.blocking_dispatch(&mut self.state).map_err(|e| e.to_string())?;
        }
        frame.destroy();
        if self.state.frame.failed {
            return Err("the capture failed".into());
        }
        Ok((desc, self.state.frame.y_invert))
    }

    /// The buffer for this size and format: the last one if it fits, else a new one.
    fn buffer_for(&mut self, desc: Layout, qh: &QueueHandle<State>) -> Result<wl_buffer::WlBuffer, String> {
        if let Some((buffer, d)) = &self.buffer
            && *d == desc
        {
            return Ok(buffer.clone());
        }
        if let Some((old, _)) = self.buffer.take() {
            old.destroy();
        }
        let Layout { format, width, height, stride } = desc;
        let size = u64::from(stride) * u64::from(height);
        if size > self.pool_size {
            self.file.set_len(size).map_err(|e| e.to_string())?;
            self.pool.resize(to_i32(size)?);
            self.pool_size = size;
        }
        let format = wl_shm::Format::try_from(format).map_err(|()| "unknown pixel format")?;
        let (width, height, stride) = (to_i32(width)?, to_i32(height)?, to_i32(stride)?);
        let buffer = self.pool.create_buffer(0, width, height, stride, format, qh, ());
        self.buffer = Some((buffer.clone(), desc));
        Ok(buffer)
    }
}

fn serve(stream: UnixStream) -> Result<(), String> {
    let mut out = stream.try_clone().map_err(|e| e.to_string())?;
    let mut cap = match Capturer::new() {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(out, "err {e}");
            return Err(e);
        }
    };
    for line in BufReader::new(stream).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let nums: Vec<i32> = line.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        let Some((dx, dy, rx, ry, rw, rh)) = (match nums[..] {
            [x, y, w, h] => on_screen(x, y, w, h, cap.state.output_size),
            _ => None,
        }) else {
            writeln!(out, "err no part of {line:?} is on the screen").map_err(|e| e.to_string())?;
            continue;
        };
        match cap.capture(rx, ry, rw, rh) {
            Ok((Layout { format, width, height, stride }, y_invert)) => {
                writeln!(out, "ok {dx} {dy} {width} {height} {stride} {format} {}", u8::from(y_invert))
                    .map_err(|e| e.to_string())?;
                cap.file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                // File to socket: the kernel copies the pixels (sendfile/splice), no buffer here.
                std::io::copy(&mut (&cap.file).take(u64::from(stride) * u64::from(height)), &mut out)
                    .map_err(|e| e.to_string())?;
            }
            Err(e) => writeln!(out, "err {e}").map_err(|e| e.to_string())?,
        }
    }
    Ok(())
}

/// The part of a region that is on the screen, and where it starts inside the region.
/// Like grim, a region may reach past the screen's edge; the client fills the rest.
fn on_screen(x: i32, y: i32, w: i32, h: i32, (sw, sh): (i32, i32)) -> Option<(i32, i32, i32, i32, i32, i32)> {
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = (x.saturating_add(w).min(sw), y.saturating_add(h).min(sh));
    (w > 0 && h > 0 && x1 > x0 && y1 > y0).then(|| (x0 - x, y0 - y, x0, y0, x1 - x0, y1 - y0))
}

/// Wayland sizes are `i32`; a frame too big for one is refused, not wrapped.
fn to_i32(n: impl TryInto<i32>) -> Result<i32, String> {
    n.try_into().map_err(|_| "the picture is too big".to_owned())
}

/// An unlinked file in `$XDG_RUNTIME_DIR`, shared with the desktop for the pixels.
fn tempfile() -> std::io::Result<File> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("beehive-capture-{}-{n}", std::process::id()));
    let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: beehive-capture <socket>");
        std::process::exit(2);
    };
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("beehive-capture: cannot listen on {path}: {e}");
            std::process::exit(1);
        }
    };
    println!("beehive-capture: listening on {path}");
    for stream in listener.incoming().flatten() {
        std::thread::spawn(move || {
            if let Err(e) = serve(stream) {
                eprintln!("beehive-capture: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::on_screen;

    #[test]
    fn regions_are_cut_to_the_screen() {
        let screen = (1920, 1080);
        assert_eq!(on_screen(100, 100, 300, 200, screen), Some((0, 0, 100, 100, 300, 200)));
        assert_eq!(on_screen(-50, -20, 100, 100, screen), Some((50, 20, 0, 0, 50, 80)));
        assert_eq!(on_screen(1800, 1000, 300, 200, screen), Some((0, 0, 1800, 1000, 120, 80)));
        assert_eq!(on_screen(3000, 3000, 10, 10, screen), None);
        assert_eq!(on_screen(0, 0, 0, 10, screen), None);
    }
}
