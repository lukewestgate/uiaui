use crate::ElementId;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, ERROR, EnumDisplayMonitors, HDC,
    HMONITOR, HRGN, RGN_OR, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, PCWSTR, w};

pub(crate) const VISIBLE_FOR: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(crate) struct Overlay {
    generation: Arc<AtomicU64>,
    sender: mpsc::Sender<Draw>,
}

struct Draw {
    bounds: Vec<(ElementId, RECT)>,
    generation: u64,
    lifetime: Option<Duration>,
    reply: mpsc::Sender<Result<HashSet<ElementId>, String>>,
}

impl Overlay {
    pub fn new() -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let live_generation = generation.clone();
        thread::Builder::new()
            .name("uia-highlight".into())
            .spawn(move || run(receiver, &live_generation))
            .map_err(|error| format!("Starting highlight thread: {error}"))?;
        Ok(Self { generation, sender })
    }

    pub fn clear(&self) -> u64 {
        self.generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }

    pub fn clear_if_current(&self, generation: u64) {
        let _ = self.generation.compare_exchange(
            generation,
            generation.wrapping_add(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Relaxed) == generation
    }

    pub fn show(
        &self,
        bounds: Vec<(ElementId, RECT)>,
        generation: u64,
        lifetime: Option<Duration>,
    ) -> Result<HashSet<ElementId>, String> {
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Draw {
                bounds,
                generation,
                lifetime,
                reply,
            })
            .map_err(|_| "The highlight renderer has stopped.")?;
        result
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| {
                self.clear_if_current(generation);
                Err("The highlight renderer did not respond.".into())
            })
    }
}

fn run(receiver: mpsc::Receiver<Draw>, generation: &AtomicU64) {
    let renderer = Renderer::new();
    let mut windows = BTreeMap::<isize, Window>::new();
    let mut active: Option<Frame> = None;
    let mut next_layout_check = Instant::now();
    loop {
        if active.as_ref().is_some_and(|frame| {
            frame.generation != generation.load(Ordering::Relaxed)
                || frame.expires.is_some_and(|until| Instant::now() >= until)
        }) {
            windows.clear();
            active = None;
        }
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        match receiver.recv_timeout(Duration::from_millis(15)) {
            Ok(draw) => {
                if generation.load(Ordering::Relaxed) != draw.generation {
                    let _ = draw
                        .reply
                        .send(Err("The highlight request was superseded.".into()));
                    continue;
                }
                let reply = renderer
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|renderer| {
                        let monitors = monitors()?;
                        let shown = renderer.draw(&draw.bounds, &monitors, &mut windows)?;
                        active = Some(Frame {
                            generation: draw.generation,
                            expires: draw.lifetime.map(|duration| Instant::now() + duration),
                            bounds: draw.bounds,
                            monitors,
                        });
                        Ok(shown)
                    });
                if reply.is_err() {
                    windows.clear();
                    active = None;
                }
                let _ = draw.reply.send(reply);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= next_layout_check {
                    next_layout_check = Instant::now() + Duration::from_millis(250);
                    if let (Ok(renderer), Some(frame)) = (&renderer, active.as_mut())
                        && frame.expires.is_none()
                        && let Ok(layout) = monitors()
                        && (layout != frame.monitors || windows.values().any(Window::dpi_changed))
                    {
                        if renderer.draw(&frame.bounds, &layout, &mut windows).is_err() {
                            windows.clear();
                        } else {
                            frame.monitors = layout;
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

struct Frame {
    generation: u64,
    expires: Option<Instant>,
    bounds: Vec<(ElementId, RECT)>,
    monitors: Vec<(isize, RECT)>,
}

struct Renderer {
    instance: HINSTANCE,
    class: Vec<u16>,
}
struct Window(HWND, u32);

impl Window {
    fn dpi_changed(&self) -> bool {
        unsafe { GetDpiForWindow(self.0) }.max(96) != self.1
    }
}

unsafe extern "system" fn paint_window(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Region(HRGN);

impl Region {
    fn new(rect: RECT) -> Result<Self, String> {
        let handle = unsafe { CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom) };
        if handle.is_invalid() {
            Err("Unable to create the highlight region.".into())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

impl Renderer {
    fn new() -> Result<Self, String> {
        unsafe {
            if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                .0
                .is_null()
            {
                return Err(format!(
                    "Initializing highlight DPI: {}",
                    Error::from_thread()
                ));
            }
            let instance = HINSTANCE(GetModuleHandleW(None).map_err(|e| e.to_string())?.0);
            let class: Vec<u16> = format!("Uiaui.Highlight.{}", GetCurrentThreadId())
                .encode_utf16()
                .chain([0])
                .collect();
            // RegisterClass supplies a solid background for normal WM_PAINT processing.
            let brush = CreateSolidBrush(COLORREF(0x0040eaff));
            if brush.is_invalid() {
                return Err("Unable to create the highlight brush.".into());
            }
            let wc = WNDCLASSW {
                lpfnWndProc: Some(paint_window),
                hInstance: instance,
                hbrBackground: brush,
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                let error = Error::from_thread();
                let _ = DeleteObject(brush.into());
                return Err(format!("Registering highlight window: {error}"));
            }
            Ok(Self { instance, class })
        }
    }

    fn draw(
        &self,
        bounds: &[(ElementId, RECT)],
        monitors: &[(isize, RECT)],
        windows: &mut BTreeMap<isize, Window>,
    ) -> Result<HashSet<ElementId>, String> {
        let mut previous = std::mem::take(windows);
        let mut shown = HashSet::new();
        for &(monitor_id, monitor) in monitors {
            let visible = bounds
                .iter()
                .filter_map(|(_, bounds)| intersection(*bounds, monitor))
                .reduce(|a, b| RECT {
                    left: a.left.min(b.left),
                    top: a.top.min(b.top),
                    right: a.right.max(b.right),
                    bottom: a.bottom.max(b.bottom),
                });
            let Some(visible) = visible else {
                continue;
            };
            if let Some(window) =
                self.draw_on_monitor(bounds, visible, previous.remove(&monitor_id), &mut shown)?
            {
                windows.insert(monitor_id, window);
            }
        }
        Ok(shown)
    }

    fn draw_on_monitor(
        &self,
        bounds: &[(ElementId, RECT)],
        visible: RECT,
        existing: Option<Window>,
        shown: &mut HashSet<ElementId>,
    ) -> Result<Option<Window>, String> {
        let mut window = if let Some(window) = existing {
            unsafe {
                SetWindowPos(
                    window.0,
                    None,
                    visible.left,
                    visible.top,
                    visible.right - visible.left,
                    visible.bottom - visible.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            }
            .map_err(|e| format!("Moving highlight: {e}"))?;
            window
        } else {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW
                        | WS_EX_TOPMOST,
                    PCWSTR(self.class.as_ptr()),
                    w!(""),
                    WS_POPUP,
                    visible.left,
                    visible.top,
                    visible.right - visible.left,
                    visible.bottom - visible.top,
                    None,
                    None,
                    Some(self.instance),
                    None,
                )
            }
            .map_err(|e| format!("Creating highlight window: {e}"))?;
            Window(hwnd, 96)
        };
        let hwnd = window.0;
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        window.1 = dpi;
        let thickness = ((3 * dpi + 48) / 96) as i32;
        let region = Region::new(RECT::default())?;
        let mut has_border = false;
        for (id, edge) in bounds.iter().flat_map(|(id, bounds)| {
            edges(*bounds, thickness)
                .into_iter()
                .filter_map(move |edge| intersection(edge, visible).map(|edge| (id, edge)))
        }) {
            let clipped = Region::new(RECT {
                left: edge.left - visible.left,
                top: edge.top - visible.top,
                right: edge.right - visible.left,
                bottom: edge.bottom - visible.top,
            })?;
            if unsafe { CombineRgn(Some(region.0), Some(region.0), Some(clipped.0), RGN_OR) }.0
                == ERROR
            {
                return Err("Unable to combine highlight regions.".into());
            }
            has_border = true;
            shown.insert(*id);
        }
        if !has_border {
            return Ok(None);
        }
        unsafe {
            if SetWindowRgn(hwnd, Some(region.0), true) == 0 {
                return Err("Unable to apply the highlight region.".into());
            }
            // Win32 owns the region after SetWindowRgn succeeds.
            std::mem::forget(region);
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                .map_err(|e| e.to_string())?;
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .map_err(|e| format!("Showing highlight: {e}"))?;
        }
        Ok(Some(window))
    }
}

fn monitors() -> Result<Vec<(isize, RECT)>, String> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<(isize, RECT)>) };
        monitors.push((monitor.0 as isize, unsafe { *rect }));
        BOOL(1)
    }
    let mut monitors = Vec::<(isize, RECT)>::new();
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    }
    .as_bool()
    {
        return Err("Unable to enumerate monitors for the highlight.".into());
    }
    monitors.sort_by_key(|(id, _)| *id);
    Ok(monitors)
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterClassW(PCWSTR(self.class.as_ptr()), Some(self.instance)) };
    }
}

fn valid(rect: RECT) -> bool {
    rect.left < rect.right && rect.top < rect.bottom
}

fn intersection(a: RECT, b: RECT) -> Option<RECT> {
    let rect = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    valid(rect).then_some(rect)
}

fn edges(rect: RECT, thickness: i32) -> [RECT; 4] {
    [
        RECT {
            right: rect.left.saturating_add(thickness).min(rect.right),
            ..rect
        },
        RECT {
            left: rect.right.saturating_sub(thickness).max(rect.left),
            ..rect
        },
        RECT {
            bottom: rect.top.saturating_add(thickness).min(rect.bottom),
            ..rect
        },
        RECT {
            top: rect.bottom.saturating_sub(thickness).max(rect.top),
            ..rect
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_to_a_negative_monitor_does_not_add_an_edge_at_the_seam() {
        let bounds = RECT {
            left: -20,
            top: 10,
            right: 30,
            bottom: 40,
        };
        let left_monitor = RECT {
            left: -500,
            top: 0,
            right: 0,
            bottom: 500,
        };
        let clipped: Vec<_> = edges(bounds, 3)
            .into_iter()
            .filter_map(|edge| intersection(edge, left_monitor))
            .collect();
        assert_eq!(clipped.len(), 3);
        assert!(
            clipped
                .iter()
                .any(|rect| rect.left == -20 && rect.right == -17)
        );
        assert!(
            clipped
                .iter()
                .filter(|rect| rect.right == 0)
                .all(|rect| rect.bottom - rect.top == 3)
        );
    }
}
