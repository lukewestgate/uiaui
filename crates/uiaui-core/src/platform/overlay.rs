use crate::ElementId;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, DC_BRUSH, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, ERROR, EndPaint, EnumDisplayMonitors, FillRect, GetStockObject, HBRUSH, HDC,
    HMONITOR, HRGN, InvalidateRect, PAINTSTRUCT, RGN_OR, SetBkMode, SetDCBrushColor, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, PCWSTR, w};

pub(crate) const VISIBLE_FOR: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct OverlayStyle {
    pub rgb: [u8; 3],
    pub thickness: u8,
    pub labels: bool,
    pub reduce_motion: bool,
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self {
            rgb: [255, 234, 64],
            thickness: 3,
            labels: false,
            reduce_motion: false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Overlay {
    generation: Arc<AtomicU64>,
    sender: mpsc::Sender<Draw>,
    style: Arc<Mutex<OverlayStyle>>,
    selection: Arc<Mutex<Selection>>,
    picker: Arc<Mutex<Option<RECT>>>,
    watches: Arc<Mutex<WatchMarks>>,
}

#[derive(Default)]
struct WatchMarks {
    session: u64,
    marks: BTreeMap<ElementId, Mark>,
}

struct Draw {
    marks: Vec<Mark>,
    generation: u64,
    lifetime: Option<Duration>,
    interactive: bool,
    reply: Option<mpsc::Sender<Result<HashSet<ElementId>, String>>>,
}

#[derive(Clone, Default)]
pub(crate) struct Selection {
    pub generation: u64,
    pub revision: u64,
    pub selected: Arc<BTreeSet<ElementId>>,
    pub hover: Option<ElementId>,
    pending: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Mark {
    pub id: ElementId,
    pub bounds: RECT,
    pub change: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
struct PaintMark {
    id: ElementId,
    bounds: RECT,
    rgb: [u8; 3],
    dashed: bool,
    inner_hover: bool,
    interactive: bool,
}

pub(crate) const CHANGE_DURATION: Duration = Duration::from_millis(850);

impl Overlay {
    pub fn new() -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let live_generation = generation.clone();
        let style = Arc::new(Mutex::new(OverlayStyle::default()));
        let live_style = style.clone();
        let selection = Arc::new(Mutex::new(Selection::default()));
        let live_selection = selection.clone();
        let picker = Arc::new(Mutex::new(None));
        let live_picker = picker.clone();
        let watches = Arc::new(Mutex::new(WatchMarks::default()));
        let live_watches = watches.clone();
        thread::Builder::new()
            .name("uia-highlight".into())
            .spawn(move || {
                run(
                    receiver,
                    &live_generation,
                    &live_style,
                    &live_selection,
                    &live_picker,
                    &live_watches,
                )
            })
            .map_err(|error| format!("Starting highlight thread: {error}"))?;
        Ok(Self {
            generation,
            sender,
            style,
            selection,
            picker,
            watches,
        })
    }

    pub fn set_style(&self, style: OverlayStyle) {
        *self.style.lock().unwrap() = style;
    }

    pub fn picker_preview(&self, bounds: Option<RECT>) {
        *self.picker.lock().unwrap() = bounds.filter(|rect| valid(*rect));
    }

    pub fn watch_session(&self, session: u64) {
        *self.watches.lock().unwrap() = WatchMarks {
            session,
            marks: BTreeMap::new(),
        };
    }

    pub fn watch_mark(&self, session: u64, id: ElementId, bounds: Option<RECT>, changed: bool) {
        let mut watches = self.watches.lock().unwrap();
        if watches.session != session {
            return;
        }
        if let Some(bounds) = bounds {
            let change = watch_pulse(watches.marks.get(&id), bounds, changed, Instant::now());
            watches.marks.insert(id, Mark { id, bounds, change });
        } else {
            watches.marks.remove(&id);
        }
    }

    pub fn retain_watch_marks(&self, session: u64, mut keep: impl FnMut(ElementId) -> bool) {
        let mut watches = self.watches.lock().unwrap();
        if watches.session == session {
            watches.marks.retain(|id, _| keep(*id));
        }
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

    pub fn select(
        &self,
        revision: u64,
        selected: BTreeSet<ElementId>,
        hover: Option<ElementId>,
    ) -> bool {
        let mut state = self.selection.lock().unwrap();
        let generation = self.generation.load(Ordering::Relaxed);
        if state.generation == generation && revision <= state.revision {
            return false;
        }
        let wake = state.generation != generation || !state.pending;
        *state = Selection {
            generation,
            revision,
            selected: Arc::new(selected),
            hover,
            pending: true,
        };
        wake
    }

    pub fn take_selection(&self) -> Option<Selection> {
        let mut state = self.selection.lock().unwrap();
        if !state.pending || !self.is_current(state.generation) {
            return None;
        }
        state.pending = false;
        Some(state.clone())
    }

    pub fn show_selection(&self, marks: Vec<Mark>, generation: u64) -> Result<(), String> {
        self.sender
            .send(Draw {
                marks,
                generation,
                lifetime: None,
                interactive: true,
                reply: None,
            })
            .map_err(|_| "The highlight renderer has stopped.".into())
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
                marks: bounds
                    .into_iter()
                    .map(|(id, bounds)| Mark {
                        id,
                        bounds,
                        change: None,
                    })
                    .collect(),
                generation,
                lifetime,
                interactive: false,
                reply: Some(reply),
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

fn watch_pulse(
    previous: Option<&Mark>,
    bounds: RECT,
    changed: bool,
    now: Instant,
) -> Option<Instant> {
    let previous = previous.filter(|mark| mark.bounds == bounds)?;
    let active = previous
        .change
        .filter(|at| now.saturating_duration_since(*at) < CHANGE_DURATION);
    if !changed {
        active
    } else {
        active.is_none().then_some(now)
    }
}

fn run(
    receiver: mpsc::Receiver<Draw>,
    generation: &AtomicU64,
    style: &Mutex<OverlayStyle>,
    selection: &Mutex<Selection>,
    picker: &Mutex<Option<RECT>>,
    watches: &Mutex<WatchMarks>,
) {
    let renderer = Renderer::new();
    let mut windows = BTreeMap::<isize, Window>::new();
    let mut active: Option<Frame> = None;
    let mut next_layout_check = Instant::now();
    let mut system_reduced = system_reduced_motion();
    let mut picker_windows = BTreeMap::new();
    let mut picker_frame = None;
    let mut picker_layout_check = Instant::now();
    loop {
        let preview = *picker.lock().unwrap();
        if preview.is_none() {
            picker_windows.clear();
            picker_frame = None;
        } else if let (Ok(renderer), Some(bounds)) = (&renderer, preview) {
            let now = Instant::now();
            let mut style = effective_style(style, system_reduced);
            style.labels = false;
            if picker_frame != Some((bounds, style)) || now >= picker_layout_check {
                picker_layout_check = now + Duration::from_millis(250);
                let marks = [PaintMark {
                    id: 0,
                    bounds,
                    rgb: [143, 206, 255],
                    dashed: true,
                    inner_hover: false,
                    interactive: true,
                }];
                if let Ok(monitors) = monitors() {
                    if renderer
                        .draw(&marks, &monitors, &mut picker_windows, style)
                        .is_err()
                    {
                        picker_windows.clear();
                    }
                    picker_frame = Some((bounds, style));
                }
            }
        }
        if active.as_ref().is_some_and(|frame| {
            frame.generation != generation.load(Ordering::Relaxed)
                || frame.expires.is_some_and(|until| Instant::now() >= until)
        }) {
            active = None;
            if watches.lock().unwrap().marks.is_empty() {
                windows.clear();
            }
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
                    if let Some(reply) = draw.reply {
                        let _ = reply.send(Err("The highlight request was superseded.".into()));
                    }
                    continue;
                }
                let reply = renderer
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|renderer| {
                        let monitors = monitors()?;
                        let current_style = effective_style(style, system_reduced);
                        let now = Instant::now();
                        let mut paint = compose(
                            &draw.marks,
                            draw.interactive,
                            draw.generation,
                            &selection.lock().unwrap(),
                            current_style,
                            now,
                        );
                        merge_watch_marks(
                            &mut paint,
                            &watches.lock().unwrap().marks,
                            current_style,
                            now,
                        );
                        let mut shown =
                            renderer.draw(&paint, &monitors, &mut windows, current_style)?;
                        if draw.reply.is_some() {
                            shown.retain(|id| draw.marks.iter().any(|mark| mark.id == *id));
                        }
                        active = Some(Frame {
                            generation: draw.generation,
                            expires: draw.lifetime.map(|duration| Instant::now() + duration),
                            marks: draw.marks,
                            interactive: draw.interactive,
                            paint,
                            monitors,
                            style: current_style,
                        });
                        Ok(shown)
                    });
                if reply.is_err() {
                    windows.clear();
                    active = None;
                }
                if let Some(sender) = draw.reply {
                    let _ = sender.send(reply);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if active.is_none()
                    && !watches.lock().unwrap().marks.is_empty()
                    && let Ok(monitors) = monitors()
                {
                    active = Some(Frame {
                        generation: generation.load(Ordering::Relaxed),
                        expires: None,
                        marks: Vec::new(),
                        interactive: false,
                        paint: Vec::new(),
                        monitors,
                        style: effective_style(style, system_reduced),
                    });
                }
                if active.is_none() {
                    windows.clear();
                }
                if let (Ok(renderer), Some(frame)) = (&renderer, active.as_mut()) {
                    let layout = if now >= next_layout_check {
                        next_layout_check = now + Duration::from_millis(250);
                        system_reduced = system_reduced_motion();
                        monitors().ok()
                    } else {
                        None
                    };
                    let current_style = effective_style(style, system_reduced);
                    let mut paint = compose(
                        &frame.marks,
                        frame.interactive,
                        frame.generation,
                        &selection.lock().unwrap(),
                        current_style,
                        now,
                    );
                    merge_watch_marks(
                        &mut paint,
                        &watches.lock().unwrap().marks,
                        current_style,
                        now,
                    );
                    if paint != frame.paint
                        || current_style != frame.style
                        || layout.as_ref().is_some_and(|layout| {
                            *layout != frame.monitors || windows.values().any(Window::dpi_changed)
                        })
                    {
                        if let Some(layout) = layout {
                            frame.monitors = layout;
                        }
                        if renderer
                            .draw(&paint, &frame.monitors, &mut windows, current_style)
                            .is_err()
                        {
                            windows.clear();
                        } else {
                            frame.style = current_style;
                            frame.paint = paint;
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn merge_watch_marks(
    paint: &mut Vec<PaintMark>,
    watches: &BTreeMap<ElementId, Mark>,
    style: OverlayStyle,
    now: Instant,
) {
    if watches.is_empty() {
        return;
    }
    let mut matched = HashSet::new();
    for painted in paint.iter_mut() {
        if let Some(watch) = watches.get(&painted.id) {
            matched.insert(painted.id);
            painted.bounds = watch.bounds;
            painted.rgb = pulse_color(painted.rgb, !painted.dashed, watch.change, style, now);
        }
    }
    paint.extend(
        watches
            .values()
            .filter(|mark| !matched.contains(&mark.id))
            .map(|mark| PaintMark {
                id: mark.id,
                bounds: mark.bounds,
                rgb: pulse_color(style.rgb, true, mark.change, style, now),
                dashed: false,
                inner_hover: false,
                interactive: false,
            }),
    );
}

fn effective_style(style: &Mutex<OverlayStyle>, system_reduced: bool) -> OverlayStyle {
    let mut style = *style.lock().unwrap();
    style.reduce_motion |= system_reduced;
    style
}

fn system_reduced_motion() -> bool {
    let mut enabled = BOOL(1);
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && !enabled.as_bool()
}

struct Frame {
    generation: u64,
    expires: Option<Instant>,
    marks: Vec<Mark>,
    interactive: bool,
    paint: Vec<PaintMark>,
    monitors: Vec<(isize, RECT)>,
    style: OverlayStyle,
}

fn compose(
    marks: &[Mark],
    interactive: bool,
    generation: u64,
    selection: &Selection,
    style: OverlayStyle,
    now: Instant,
) -> Vec<PaintMark> {
    marks
        .iter()
        .filter_map(|mark| {
            let active_selection = interactive && generation == selection.generation;
            let selected =
                !interactive || (active_selection && selection.selected.contains(&mark.id));
            let hovered = active_selection && selection.hover == Some(mark.id);
            let age = mark
                .change
                .map(|at| now.saturating_duration_since(at))
                .filter(|age| *age < CHANGE_DURATION);
            if !selected && !hovered && age.is_none() {
                return None;
            }
            let base = if selected { style.rgb } else { [143, 206, 255] };
            let rgb = pulse_color(base, selected, mark.change, style, now);
            Some(PaintMark {
                id: mark.id,
                bounds: mark.bounds,
                rgb,
                dashed: !selected,
                inner_hover: selected && hovered,
                interactive,
            })
        })
        .collect()
}

fn pulse_color(
    base: [u8; 3],
    selected: bool,
    changed: Option<Instant>,
    style: OverlayStyle,
    now: Instant,
) -> [u8; 3] {
    let Some(age) = changed
        .map(|at| now.saturating_duration_since(at))
        .filter(|age| *age < CHANGE_DURATION)
    else {
        return base;
    };
    let peak: [u8; 3] = if selected {
        [255, 162, 46]
    } else {
        [124, 158, 255]
    };
    let weight = if style.reduce_motion { 1.0 } else { beat(age) };
    std::array::from_fn(|i| {
        (f32::from(base[i]) + (f32::from(peak[i]) - f32::from(base[i])) * weight).round() as u8
    })
}

fn beat(age: Duration) -> f32 {
    const STOPS: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.18, 1.0),
        (0.27, 1.0),
        (0.43, 0.0),
        (0.58, 1.0),
        (0.67, 1.0),
        (1.0, 0.0),
    ];
    let t = age.as_secs_f32() / CHANGE_DURATION.as_secs_f32();
    for pair in STOPS.windows(2) {
        let [(start, a), (end, b)] = [pair[0], pair[1]];
        if t <= end {
            let step = (t - start) / (end - start);
            return a + (b - a) * step * step * (3.0 - 2.0 * step);
        }
    }
    0.0
}

struct Renderer {
    instance: HINSTANCE,
    class: Vec<u16>,
}
struct Window(HWND, u32, Box<PaintData>, RECT);

#[derive(Default)]
struct PaintData {
    segments: Vec<(RECT, COLORREF)>,
    labels: Vec<(ElementId, RECT, COLORREF)>,
}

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
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    if message == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if message == WM_PAINT {
        let mut paint = PAINTSTRUCT::default();
        unsafe {
            let hdc = BeginPaint(hwnd, &mut paint);
            let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PaintData;
            if let Some(data) = data.as_ref() {
                let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                for (rect, color) in &data.segments {
                    SetDCBrushColor(hdc, *color);
                    FillRect(hdc, rect, brush);
                }
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00181311));
                for &(id, mut rect, color) in &data.labels {
                    SetDCBrushColor(hdc, color);
                    FillRect(hdc, &rect, brush);
                    rect.left += 4;
                    let mut text: Vec<_> = format!("#{id}").encode_utf16().collect();
                    DrawTextW(hdc, &mut text, &mut rect, DT_SINGLELINE | DT_VCENTER);
                }
            }
            let _ = EndPaint(hwnd, &paint);
        }
        return LRESULT(0);
    }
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
            let wc = WNDCLASSW {
                lpfnWndProc: Some(paint_window),
                hInstance: instance,
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                let error = Error::from_thread();
                return Err(format!("Registering highlight window: {error}"));
            }
            Ok(Self { instance, class })
        }
    }

    fn draw(
        &self,
        bounds: &[PaintMark],
        monitors: &[(isize, RECT)],
        windows: &mut BTreeMap<isize, Window>,
        style: OverlayStyle,
    ) -> Result<HashSet<ElementId>, String> {
        let mut previous = std::mem::take(windows);
        let mut shown = HashSet::new();
        for &(monitor_id, monitor) in monitors {
            let labels: Vec<_> = bounds
                .iter()
                .filter_map(|mark| {
                    let left = mark.bounds.left;
                    let top = mark.bounds.top;
                    (style.labels
                        && left >= monitor.left
                        && left < monitor.right
                        && top >= monitor.top
                        && top < monitor.bottom)
                        .then(|| {
                            let y = top.saturating_sub(20).max(monitor.top);
                            intersection(
                                RECT {
                                    left,
                                    top: y,
                                    right: left.saturating_add(90),
                                    bottom: y.saturating_add(20),
                                },
                                monitor,
                            )
                            .map(|rect| (mark.id, rect, color(mark.rgb)))
                        })
                        .flatten()
                })
                .collect();
            let visible = bounds
                .iter()
                .filter_map(|mark| intersection(mark.bounds, monitor))
                .chain(labels.iter().map(|(_, rect, _)| *rect))
                .reduce(|a, b| RECT {
                    left: a.left.min(b.left),
                    top: a.top.min(b.top),
                    right: a.right.max(b.right),
                    bottom: a.bottom.max(b.bottom),
                });
            let Some(visible) = visible else {
                continue;
            };
            if let Some(window) = self.draw_on_monitor(
                bounds,
                visible,
                previous.remove(&monitor_id),
                &mut shown,
                style,
                &labels,
            )? {
                windows.insert(monitor_id, window);
            }
        }
        Ok(shown)
    }

    fn draw_on_monitor(
        &self,
        bounds: &[PaintMark],
        visible: RECT,
        existing: Option<Window>,
        shown: &mut HashSet<ElementId>,
        style: OverlayStyle,
        labels: &[(ElementId, RECT, COLORREF)],
    ) -> Result<Option<Window>, String> {
        let mut window = if let Some(window) = existing {
            if window.3 != visible {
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
            }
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
            let mut paint = Box::<PaintData>::default();
            unsafe {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    (&mut *paint as *mut PaintData) as isize,
                )
            };
            Window(hwnd, 96, paint, RECT::default())
        };
        let hwnd = window.0;
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let scale = |logical: u32| ((logical * dpi + 48) / 96) as i32;
        let thickness = scale(u32::from(style.thickness.clamp(1, 12)));
        let mut data = PaintData::default();
        let mut local_ids = HashSet::new();
        let relative = |rect: RECT| RECT {
            left: rect.left - visible.left,
            top: rect.top - visible.top,
            right: rect.right - visible.left,
            bottom: rect.bottom - visible.top,
        };
        for mark in bounds {
            let mut segments = |rect, weight, dashed: bool, rgb| {
                let before = data.segments.len();
                for (side, edge) in edges(rect, weight).into_iter().enumerate() {
                    for segment in segments(edge, visible, side < 2, dashed.then(|| scale(5))) {
                        data.segments.push((relative(segment), color(rgb)));
                    }
                }
                if data.segments.len() > before {
                    local_ids.insert(mark.id);
                }
            };
            if mark.interactive {
                // The dark rim sits inside the bounds and keeps both colors legible on light targets.
                let backing = if mark.dashed {
                    [18, 50, 77]
                } else {
                    [85, 65, 21]
                };
                segments(mark.bounds, thickness, mark.dashed, backing);
                let line = inset(mark.bounds, 1);
                if thickness > 1 && valid(line) {
                    segments(line, (thickness - 1).max(1), mark.dashed, mark.rgb);
                } else {
                    segments(mark.bounds, thickness, mark.dashed, mark.rgb);
                }
                if mark.inner_hover {
                    let inner = inset(mark.bounds, thickness.saturating_add(scale(2)));
                    if valid(inner) {
                        segments(inner, scale(1), true, [104, 184, 255]);
                    }
                }
            } else {
                segments(mark.bounds, thickness, false, mark.rgb);
            }
        }
        if local_ids.is_empty() {
            return Ok(None);
        }
        shown.extend(local_ids.iter().copied());
        data.labels = labels
            .iter()
            .filter(|(id, _, _)| local_ids.contains(id))
            .map(|&(id, rect, color)| (id, relative(rect), color))
            .collect();
        let geometry_changed = window.3 != visible
            || window.1 != dpi
            || !window
                .2
                .segments
                .iter()
                .map(|(rect, _)| rect)
                .eq(data.segments.iter().map(|(rect, _)| rect))
            || !window
                .2
                .labels
                .iter()
                .map(|(_, rect, _)| rect)
                .eq(data.labels.iter().map(|(_, rect, _)| rect));
        if geometry_changed {
            let region = Region::new(RECT::default())?;
            for rect in data
                .segments
                .iter()
                .map(|(rect, _)| *rect)
                .chain(data.labels.iter().map(|(_, rect, _)| *rect))
            {
                let clipped = Region::new(rect)?;
                if unsafe { CombineRgn(Some(region.0), Some(region.0), Some(clipped.0), RGN_OR) }.0
                    == ERROR
                {
                    return Err("Unable to combine highlight regions.".into());
                }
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
        }
        window.1 = dpi;
        *window.2 = data;
        window.3 = visible;
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        Ok(Some(window))
    }
}

fn color([r, g, b]: [u8; 3]) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}

fn inset(rect: RECT, by: i32) -> RECT {
    RECT {
        left: rect.left.saturating_add(by),
        top: rect.top.saturating_add(by),
        right: rect.right.saturating_sub(by),
        bottom: rect.bottom.saturating_sub(by),
    }
}

fn segments(edge: RECT, clip: RECT, vertical: bool, dash: Option<i32>) -> Vec<RECT> {
    let Some(clipped) = intersection(edge, clip) else {
        return Vec::new();
    };
    let Some(dash) = dash else {
        return vec![clipped];
    };
    let (origin, start, end) = if vertical {
        (edge.top, clipped.top, clipped.bottom)
    } else {
        (edge.left, clipped.left, clipped.right)
    };
    let period = i64::from(dash) * 2;
    let origin = i64::from(origin);
    let mut at = origin + (i64::from(start) - origin).div_euclid(period) * period;
    let mut result = Vec::new();
    while at < i64::from(end) {
        let lo = at.max(i64::from(start)) as i32;
        let hi = (at + i64::from(dash)).min(i64::from(end)) as i32;
        if lo < hi {
            result.push(if vertical {
                RECT {
                    top: lo,
                    bottom: hi,
                    ..clipped
                }
            } else {
                RECT {
                    left: lo,
                    right: hi,
                    ..clipped
                }
            });
        }
        at += period;
    }
    result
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
    fn watch_outline_pulses_and_survives_manual_highlight_changes() {
        let now = Instant::now();
        let style = OverlayStyle::default();
        let bounds = RECT {
            left: 10,
            top: 20,
            right: 100,
            bottom: 60,
        };
        let watch = Mark {
            id: 1,
            bounds,
            change: Some(now),
        };
        let watches = BTreeMap::from([(watch.id, watch)]);
        for (ms, rgb) in [
            (0, style.rgb),
            (190, [255, 162, 46]),
            (365, style.rgb),
            (530, [255, 162, 46]),
            (850, style.rgb),
        ] {
            let mut paint = Vec::new();
            merge_watch_marks(&mut paint, &watches, style, now + Duration::from_millis(ms));
            assert_eq!(paint.len(), 1);
            assert_eq!(paint[0].rgb, rgb);
        }
        let later = now + Duration::from_millis(190);
        let mut paint = compose(
            &[Mark {
                change: None,
                ..watch
            }],
            false,
            0,
            &Selection::default(),
            style,
            later,
        );
        merge_watch_marks(&mut paint, &watches, style, later);
        assert_eq!(paint.len(), 1);
        assert_eq!(paint[0].rgb, [255, 162, 46]);

        let overlay = Overlay::new().unwrap();
        overlay.watch_session(7);
        overlay.watch_mark(7, 1, Some(bounds), false);
        overlay.clear();
        assert_eq!(overlay.watches.lock().unwrap().marks.len(), 1);
        overlay.watch_session(8);
        overlay.watch_mark(7, 1, Some(bounds), false);
        assert!(overlay.watches.lock().unwrap().marks.is_empty());
    }

    #[test]
    fn a_watch_update_interrupts_the_pulse_and_replaces_the_bounds() {
        let now = Instant::now();
        let bounds = RECT {
            left: 10,
            top: 20,
            right: 100,
            bottom: 60,
        };
        let resized = RECT {
            right: 160,
            ..bounds
        };
        let mut watch = Mark {
            id: 1,
            bounds,
            change: None,
        };
        assert_eq!(watch_pulse(Some(&watch), bounds, true, now), Some(now));
        watch.change = Some(now);
        let during = now + Duration::from_millis(190);
        assert_eq!(watch_pulse(Some(&watch), bounds, false, during), Some(now));
        assert_eq!(watch_pulse(Some(&watch), bounds, true, during), None);
        assert_eq!(watch_pulse(Some(&watch), resized, false, during), None);
        assert_eq!(watch_pulse(Some(&watch), resized, true, during), None);
        let after = now + CHANGE_DURATION;
        assert_eq!(watch_pulse(Some(&watch), bounds, true, after), Some(after));

        let style = OverlayStyle::default();
        let manual = Mark {
            change: None,
            ..watch
        };
        let mut paint = compose(&[manual], false, 0, &Selection::default(), style, during);
        let watch = Mark {
            bounds: resized,
            change: None,
            ..watch
        };
        merge_watch_marks(
            &mut paint,
            &BTreeMap::from([(watch.id, watch)]),
            style,
            during,
        );
        assert_eq!(paint[0].bounds, resized);
        assert_eq!(paint[0].rgb, style.rgb);
    }

    #[test]
    fn desktop_hover_is_independent_of_selection_and_color_pulses() {
        let now = Instant::now();
        let bounds = RECT {
            left: 10,
            top: 20,
            right: 100,
            bottom: 60,
        };
        let marks = [
            Mark {
                id: 1,
                bounds,
                change: Some(now),
            },
            Mark {
                id: 2,
                bounds,
                change: None,
            },
            Mark {
                id: 3,
                bounds,
                change: Some(now),
            },
        ];
        let mut selection = Selection {
            generation: 1,
            selected: Arc::new(BTreeSet::from([1])),
            hover: Some(2),
            ..Default::default()
        };
        let style = OverlayStyle::default();
        let frames: Vec<_> = [0, 190, 365, 530, 850]
            .into_iter()
            .map(|ms| {
                compose(
                    &marks,
                    true,
                    1,
                    &selection,
                    style,
                    now + Duration::from_millis(ms),
                )
            })
            .collect();
        assert_eq!(frames[0][0].rgb, style.rgb);
        assert_eq!(frames[1][0].rgb, [255, 162, 46]);
        assert_eq!(frames[2][0].rgb, style.rgb);
        assert_eq!(frames[3][0].rgb, frames[1][0].rgb);
        assert!(
            frames
                .iter()
                .all(|frame| frame[0].bounds == bounds && !frame[0].dashed)
        );
        assert!(frames[0][1].dashed && frames[0][2].dashed);
        assert_eq!(frames[4].len(), 2);
        selection.hover = Some(1);
        let after = compose(&marks, true, 1, &selection, style, now + CHANGE_DURATION);
        assert_eq!(after.len(), 1);
        assert!(after[0].inner_hover);
        selection.hover = None;
        assert!(!compose(&marks, true, 1, &selection, style, now + CHANGE_DURATION)[0].inner_hover);
    }

    #[test]
    fn desktop_selection_coalesces_and_rejects_old_revisions() {
        let overlay = Overlay::new().unwrap();
        overlay.clear();
        assert!(overlay.select(1, BTreeSet::from([1]), Some(2)));
        assert!(!overlay.select(3, BTreeSet::from([1, 2]), Some(3)));
        assert!(!overlay.select(2, BTreeSet::new(), None));
        let selection = overlay.take_selection().unwrap();
        assert_eq!(selection.revision, 3);
        assert_eq!(selection.hover, Some(3));
        assert_eq!(*selection.selected, BTreeSet::from([1, 2]));
        overlay.clear();
        assert!(overlay.take_selection().is_none());
    }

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
