//! Interactive GDI graph surface. The keyed widget owns this state for its HWND lifetime.
use super::*;
use crate::graph3d::{Camera, Graph, pick};
use std::collections::BTreeMap;

pub(super) const CHANGED: u32 = 0x7f01;
const SUBCLASS: usize = 0x47524150;
pub(super) struct View {
    graph: Graph,
    camera: Camera,
    drag: Option<(i32, i32, i32, i32)>,
    points: Vec<(String, [f64; 3])>,
    dark: bool,
    pub selected: Option<String>,
}
impl View {
    pub unsafe fn attach(hwnd: HWND, value: &Value) -> Result<Box<Self>> {
        let graph = Graph::parse(value)?;
        let mut view = Box::new(Self {
            selected: graph.selected.clone(),
            graph,
            camera: Camera::default(),
            drag: None,
            points: vec![],
            dark: false,
        });
        if SetWindowSubclass(hwnd, Some(proc), SUBCLASS, &mut *view as *mut Self as usize) == 0 {
            bail!("Graph subclass attachment failed");
        }
        Ok(view)
    }
    pub unsafe fn update(&mut self, hwnd: HWND, value: &Value, dark: bool) {
        // Parsing is already validated at the frame boundary. Keep camera and
        // capture state when refreshing selection or graph content.
        if let Ok(graph) = Graph::parse(value) {
            self.selected = graph.selected.clone();
            self.graph = graph;
            self.dark = dark;
            InvalidateRect(hwnd, null(), 0);
        }
    }
    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rect: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rect);
        let bg = if self.dark { 0x00251f1b } else { 0x00faf7f3 };
        let ink = if self.dark { 0x00eee8e0 } else { 0x003b3028 };
        let brush = CreateSolidBrush(bg);
        FillRect(dc, &rect, brush);
        DeleteObject(brush);
        let saved = SaveDC(dc);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, ink);
        SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0));
        let projected: BTreeMap<_, _> = self
            .graph
            .positions()
            .into_iter()
            .map(|(id, p)| {
                (
                    id,
                    self.camera
                        .project(p, rect.right as f64, rect.bottom as f64),
                )
            })
            .collect();
        self.points = projected.iter().map(|(id, p)| (id.clone(), *p)).collect();
        for edge in &self.graph.edges {
            let a = projected[&edge.from];
            let b = projected[&edge.to];
            let (style, color) = match edge.kind.as_str() {
                "implements" => (PS_SOLID, 0x009b8b32),
                "defines" => (PS_SOLID, 0x009064aa),
                "depends" => (PS_DASH, 0x005398bc),
                "evidences" => (PS_DOT, 0x006eaa55),
                "references" => (PS_DASH, 0x00b7916c),
                _ => (PS_DOT, 0x008e8680),
            };
            let pen = CreatePen(style, 1, color);
            let old = SelectObject(dc, pen);
            MoveToEx(dc, a[0] as i32, a[1] as i32, std::ptr::null_mut());
            LineTo(dc, b[0] as i32, b[1] as i32);
            // A small directional chevron distinguishes source and destination.
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let length = dx.hypot(dy);
            if length > 30.0 {
                let x = a[0] + dx * 0.68;
                let y = a[1] + dy * 0.68;
                let ux = dx / length;
                let uy = dy / length;
                MoveToEx(
                    dc,
                    (x - ux * 7.0 - uy * 4.0) as i32,
                    (y - uy * 7.0 + ux * 4.0) as i32,
                    std::ptr::null_mut(),
                );
                LineTo(dc, x as i32, y as i32);
                LineTo(
                    dc,
                    (x - ux * 7.0 + uy * 4.0) as i32,
                    (y - uy * 7.0 - ux * 4.0) as i32,
                );
            }
            SelectObject(dc, old);
            DeleteObject(pen);
        }
        let mut nodes: Vec<_> = self.graph.nodes.iter().collect();
        nodes.sort_by(|a, b| projected[&a.id][2].total_cmp(&projected[&b.id][2]));
        for node in nodes {
            let p = projected[&node.id];
            let x = p[0] as i32;
            let y = p[1] as i32;
            let selected = self.selected.as_ref() == Some(&node.id);
            let radius = if selected { 12 } else { 9 };
            let (color, shape) = match node.kind.as_str() {
                "specification" => (0x009064aa, 0),
                "code" => (0x00cc9452, 1),
                "knowledge" => (0x0078ad4c, 2),
                "tool" => (0x00459ed8, 3),
                "skill" => (0x00af75c4, 4),
                "observation" => (0x00aaa044, 5),
                _ => (0x009a938c, 2),
            };
            let pen = CreatePen(
                PS_SOLID,
                if selected { 3 } else { 1 },
                if selected { ink } else { color },
            );
            let brush = CreateSolidBrush(color);
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, brush);
            match shape {
                0 => {
                    Rectangle(dc, x - radius, y - radius, x + radius, y + radius);
                }
                1 => {
                    RoundRect(
                        dc,
                        x - radius - 2,
                        y - radius,
                        x + radius + 2,
                        y + radius,
                        5,
                        5,
                    );
                }
                2 => {
                    Ellipse(dc, x - radius, y - radius, x + radius, y + radius);
                }
                _ => {
                    let sides = if shape == 3 {
                        3
                    } else if shape == 4 {
                        6
                    } else {
                        4
                    };
                    let points: Vec<POINT> = (0..sides)
                        .map(|i| {
                            let a = i as f64 * std::f64::consts::TAU / sides as f64
                                - std::f64::consts::FRAC_PI_2;
                            POINT {
                                x: x + (a.cos() * radius as f64) as i32,
                                y: y + (a.sin() * radius as f64) as i32,
                            }
                        })
                        .collect();
                    Polygon(dc, points.as_ptr(), points.len() as i32);
                }
            }
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(pen);
            DeleteObject(brush);
            if self.graph.nodes.len() <= 70 || selected {
                let label: String = node.label.chars().take(48).collect();
                let mut r = RECT {
                    left: x + 15,
                    top: y - 10,
                    right: (x + 250).min(rect.right - 8),
                    bottom: y + 16,
                };
                DrawTextW(
                    dc,
                    wide(&label).as_ptr(),
                    -1,
                    &mut r,
                    DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
        let hint = if self.graph.nodes.is_empty() {
            "No graph nodes yet. Add a definition or retain evidence."
        } else {
            "Drag to rotate · Wheel to zoom · Click a node to inspect"
        };
        let mut hint_rect = RECT {
            left: 12,
            top: 10,
            right: rect.right - 12,
            bottom: 40,
        };
        DrawTextW(
            dc,
            wide(hint).as_ptr(),
            -1,
            &mut hint_rect,
            DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        RestoreDC(dc, saved);
        EndPaint(hwnd, &ps);
    }
}
unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    _: usize,
    data: usize,
) -> isize {
    let x = lp as i16 as i32;
    let y = (lp >> 16) as i16 as i32;
    match msg {
        WM_PAINT => {
            (&mut *(data as *mut View)).paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONDOWN => {
            if IsWindowEnabled(hwnd) != 0 {
                (&mut *(data as *mut View)).drag = Some((x, y, x, y));
                SetFocus(hwnd);
                SetCapture(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let view = &mut *(data as *mut View);
            if let Some((sx, sy, px, py)) = view.drag {
                view.camera.rotate((x - px) as f64, (y - py) as f64);
                view.drag = Some((sx, sy, x, y));
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let changed = {
                let view = &mut *(data as *mut View);
                let hit = view
                    .drag
                    .take()
                    .filter(|(sx, sy, _, _)| (x - sx).abs() + (y - sy).abs() <= 5)
                    .and_then(|_| pick(&view.points, x as f64, y as f64, 15.0));
                if let Some(id) = hit {
                    view.selected = Some(id);
                    true
                } else {
                    false
                }
            };
            // Both calls can synchronously reenter native handlers. No View
            // reference survives them, including the capture-change callback.
            ReleaseCapture();
            if changed {
                InvalidateRect(hwnd, null(), 0);
                SendMessageW(GetParent(hwnd), WM_COMMAND, (CHANGED as usize) << 16, hwnd);
            }
            0
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            (&mut *(data as *mut View)).drag = None;
            0
        }
        WM_MOUSEWHEEL => {
            if IsWindowEnabled(hwnd) != 0 {
                (&mut *(data as *mut View))
                    .camera
                    .zoom((wp >> 16) as i16 as f64 / 120.0);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(proc), SUBCLASS);
            DefSubclassProc(hwnd, msg, wp, lp)
        }
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}
