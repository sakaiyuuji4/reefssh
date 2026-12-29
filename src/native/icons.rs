//! Lucide 0.468 outlines from ReefSSH's original toolbar (see THIRD-PARTY-NOTICES).
use iced::{Color, Element, Point, Rectangle, Renderer, Theme, color, mouse, widget::canvas};
use kurbo::{BezPath, PathEl};
use std::sync::OnceLock;

fn path(data: &str) -> canvas::Path {
    let pos = |p: kurbo::Point| Point::new(p.x as f32, p.y as f32);
    let parsed = BezPath::from_svg(data).expect("bundled path checked in icon tests");
    canvas::Path::new(|b| {
        for &part in parsed.elements() {
            match part {
                PathEl::MoveTo(p) => b.move_to(pos(p)),
                PathEl::LineTo(p) => b.line_to(pos(p)),
                PathEl::QuadTo(c, p) => b.quadratic_curve_to(pos(c), pos(p)),
                PathEl::CurveTo(c, d, p) => b.bezier_curve_to(pos(c), pos(d), pos(p)),
                PathEl::ClosePath => b.close(),
            }
        }
    })
}

macro_rules! outlines {
    ($($name:literal => $d:literal,)+) => {
        fn outline(name:&str)-> &'static canvas::Path {
            match name {
                $($name=>{static SHAPE:OnceLock<canvas::Path>=OnceLock::new();SHAPE.get_or_init(||path($d))},)+
                _=>{debug_assert!(false,"unknown icon {name}");outline("SquareTerminal")}
            }
        }
        #[test]
        fn all_outlines_parse() {
            $(assert!(BezPath::from_svg($d).is_ok(),$name);)+
        }
    }
}

outlines! {
    "Star" => "M12 2 15 8.4 22 9.3 16.9 14.2 18.2 21 12 17.7 5.8 21 7.1 14.2 2 9.3 9 8.4Z",
    "X" => "M18 6 6 18 M0 0m6 6 12 12",
    "FolderOpen" => "M0 0m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2",
    "Folder" => "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
    "FolderPlus" => "M12 10v6 M9 13h6 M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
    "Server" => "M4 2H20a2 2 0 0 1 2 2V8a2 2 0 0 1 -2 2H4a2 2 0 0 1 -2 -2V4a2 2 0 0 1 2 -2Z M4 14H20a2 2 0 0 1 2 2V20a2 2 0 0 1 -2 2H4a2 2 0 0 1 -2 -2V16a2 2 0 0 1 2 -2Z M6 6L6.01 6 M6 18L6.01 18",
    "Network" => "M17 16H21a1 1 0 0 1 1 1V21a1 1 0 0 1 -1 1H17a1 1 0 0 1 -1 -1V17a1 1 0 0 1 1 -1Z M3 16H7a1 1 0 0 1 1 1V21a1 1 0 0 1 -1 1H3a1 1 0 0 1 -1 -1V17a1 1 0 0 1 1 -1Z M10 2H14a1 1 0 0 1 1 1V7a1 1 0 0 1 -1 1H10a1 1 0 0 1 -1 -1V3a1 1 0 0 1 1 -1Z M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3 M12 12V8",
    "Cpu" => "M6 4H18a2 2 0 0 1 2 2V18a2 2 0 0 1 -2 2H6a2 2 0 0 1 -2 -2V6a2 2 0 0 1 2 -2Z M10 9H14a1 1 0 0 1 1 1V14a1 1 0 0 1 -1 1H10a1 1 0 0 1 -1 -1V10a1 1 0 0 1 1 -1Z M15 2v2 M15 20v2 M2 15h2 M2 9h2 M20 15h2 M20 9h2 M9 2v2 M9 20v2",
    "MemoryStick" => "M6 19v-3 M10 19v-3 M14 19v-3 M18 19v-3 M8 11V9 M16 11V9 M12 11V9 M2 15h20 M2 7a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v1.1a2 2 0 0 0 0 3.837V17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-5.1a2 2 0 0 0 0-3.837Z",
    "Activity" => "M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2",
    "HardDrive" => "M22 12L2 12 M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z M6 16L6.01 16 M10 16L10.01 16",
    "ArrowUp" => "M0 0m5 12 7-7 7 7 M12 19V5",
    "ArrowDown" => "M12 5v14 M0 0m19 12-7 7-7-7",
    "ArrowLeft" => "M0 0m12 19-7-7 7-7 M19 12H5",
    "ArrowRight" => "M5 12h14 M0 0m12 5 7 7-7 7",
    "ChevronRight" => "M0 0m9 18 6-6-6-6",
    "ChevronDown" => "M0 0m6 9 6 6 6-6",
    "ChevronsUpDown" => "M0 0m7 15 5 5 5-5 M0 0m7 9 5-5 5 5",
    "History" => "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8 M3 3v5h5 M12 7v5l4 2",
    "Copy" => "M10 8H20a2 2 0 0 1 2 2V20a2 2 0 0 1 -2 2H10a2 2 0 0 1 -2 -2V10a2 2 0 0 1 2 -2Z M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2",
    "ClipboardPaste" => "M15 2H9a1 1 0 0 0-1 1v2c0 .6.4 1 1 1h6c.6 0 1-.4 1-1V3c0-.6-.4-1-1-1Z M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2M16 4h2a2 2 0 0 1 2 2v2M11 14h10 M0 0m17 10 4 4-4 4",
    "Plus" => "M5 12h14 M12 5v14",
    "Check" => "M20 6 9 17l-5-5",
    "Trash2" => "M3 6h18 M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6 M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2 M10 11L10 17 M14 11L14 17",
    "Search" => "M3 11a8 8 0 1 0 16 0a8 8 0 1 0 -16 0Z M0 0m21 21-4.3-4.3",
    "Settings" => "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z M9 12a3 3 0 1 0 6 0a3 3 0 1 0 -6 0Z",
    "Maximize" => "M8 3H5a2 2 0 0 0-2 2v3 M21 8V5a2 2 0 0 0-2-2h-3 M3 16v3a2 2 0 0 0 2 2h3 M16 21h3a2 2 0 0 0 2-2v-3",
    "Minimize" => "M8 3v3a2 2 0 0 1-2 2H3 M21 8h-3a2 2 0 0 1-2-2V3 M3 16h3a2 2 0 0 1 2 2v3 M16 21v-3a2 2 0 0 1 2-2h3",
    "PanelLeft" => "M5 3H19a2 2 0 0 1 2 2V19a2 2 0 0 1 -2 2H5a2 2 0 0 1 -2 -2V5a2 2 0 0 1 2 -2Z M9 3v18",
    "PanelBottom" => "M5 3H19a2 2 0 0 1 2 2V19a2 2 0 0 1 -2 2H5a2 2 0 0 1 -2 -2V5a2 2 0 0 1 2 -2Z M3 15h18",
    "RefreshCw" => "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8 M21 3v5h-5 M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16 M8 16H3v5",
    "RotateCw" => "M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8 M21 3v5h-5",
    "Download" => "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4 M7 10 12 15 17 10 M12 15L12 3",
    "Upload" => "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4 M17 8 12 3 7 8 M12 3L12 15",
    "House" => "M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8 M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
    "File" => "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z M14 2v4a2 2 0 0 0 2 2h4",
    "FileText" => "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z M14 2v4a2 2 0 0 0 2 2h4 M10 9H8 M16 13H8 M16 17H8",
    "FileArchive" => "M10 12v-1 M10 18v-2 M10 7V6 M14 2v4a2 2 0 0 0 2 2h4 M15.5 22H18a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v16a2 2 0 0 0 .274 1.01 M8 20a2 2 0 1 0 4 0a2 2 0 1 0 -4 0Z",
    "FileCog" => "M14 2v4a2 2 0 0 0 2 2h4 M0 0m3.2 12.9-.9-.4 M0 0m3.2 15.1-.9.4 M4.677 21.5a2 2 0 0 0 1.313.5H18a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v2.5 M0 0m4.9 11.2-.4-.9 M0 0m4.9 16.8-.4.9 M0 0m7.5 10.3-.4.9 M0 0m7.5 17.7-.4-.9 M0 0m9.7 12.5-.9.4 M0 0m9.7 15.5-.9-.4 M3 14a3 3 0 1 0 6 0a3 3 0 1 0 -6 0Z",
    "SquareTerminal" => "M0 0m7 11 2-2-2-2 M11 13h4 M5 3H19a2 2 0 0 1 2 2V19a2 2 0 0 1 -2 2H5a2 2 0 0 1 -2 -2V5a2 2 0 0 1 2 -2Z",
    "Terminal" => "M4 17 10 11 4 5 M12 19L20 19",
    "SquarePen" => "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7 M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z",
    "Pencil" => "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z M0 0m15 5 4 4",
    "Save" => "M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7 M7 3v4a1 1 0 0 0 1 1h7",
    "KeyRound" => "M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z M16 7.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0Z",
    "LockKeyhole" => "M11 16a1 1 0 1 0 2 0a1 1 0 1 0 -2 0Z M5 10H19a2 2 0 0 1 2 2V20a2 2 0 0 1 -2 2H5a2 2 0 0 1 -2 -2V12a2 2 0 0 1 2 -2Z M7 10V7a5 5 0 0 1 10 0v3",
    "Key" => "M0 0m15.5 7.5 2.3 2.3a1 1 0 0 0 1.4 0l2.1-2.1a1 1 0 0 0 0-1.4L19 4 M0 0m21 2-9.6 9.6 M2 15.5a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0 -11 0Z",
    "CircleAlert" => "M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0Z M12 8L12 12 M12 16L12.01 16",
    "ShieldCheck" => "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z M0 0m9 12 2 2 4-4",
    "Eye" => "M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0 M9 12a3 3 0 1 0 6 0a3 3 0 1 0 -6 0Z",
    "EyeOff" => "M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49 M14.084 14.158a3 3 0 0 1-4.242-4.242 M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143 M0 0m2 2 20 20",
    "Play" => "M6 3 20 12 6 21 6 3Z",
    "Pause" => "M15 4H17a1 1 0 0 1 1 1V19a1 1 0 0 1 -1 1H15a1 1 0 0 1 -1 -1V5a1 1 0 0 1 1 -1Z M7 4H9a1 1 0 0 1 1 1V19a1 1 0 0 1 -1 1H7a1 1 0 0 1 -1 -1V5a1 1 0 0 1 1 -1Z",
    "List" => "M3 12h.01 M3 18h.01 M3 6h.01 M8 12h13 M8 18h13 M8 6h13",
    "Gauge" => "M0 0m12 14 4-4 M3.34 19a10 10 0 1 1 17.32 0",
    "CornerDownLeft" => "M9 10 4 15 9 20 M20 4v7a4 4 0 0 1-4 4H4",
    "Unplug" => "M0 0m19 5 3-3 M0 0m2 22 3-3 M6.3 20.3a2.4 2.4 0 0 0 3.4 0L12 18l-6-6-2.3 2.3a2.4 2.4 0 0 0 0 3.4Z M7.5 13.5 10 11 M10.5 16.5 13 14 M0 0m12 6 6 6 2.3-2.3a2.4 2.4 0 0 0 0-3.4l-2.6-2.6a2.4 2.4 0 0 0-3.4 0Z",
    "PlugZap" => "M6.3 20.3a2.4 2.4 0 0 0 3.4 0L12 18l-6-6-2.3 2.3a2.4 2.4 0 0 0 0 3.4Z M0 0m2 22 3-3 M7.5 13.5 10 11 M10.5 16.5 13 14 M0 0m18 3-4 4h6l-4 4",
    "Layers" => "M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12 M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17",
    "LayoutGrid" => "M4 3H9a1 1 0 0 1 1 1V9a1 1 0 0 1 -1 1H4a1 1 0 0 1 -1 -1V4a1 1 0 0 1 1 -1Z M15 3H20a1 1 0 0 1 1 1V9a1 1 0 0 1 -1 1H15a1 1 0 0 1 -1 -1V4a1 1 0 0 1 1 -1Z M15 14H20a1 1 0 0 1 1 1V20a1 1 0 0 1 -1 1H15a1 1 0 0 1 -1 -1V15a1 1 0 0 1 1 -1Z M4 14H9a1 1 0 0 1 1 1V20a1 1 0 0 1 -1 1H4a1 1 0 0 1 -1 -1V15a1 1 0 0 1 1 -1Z",
    "Eraser" => "M0 0m7 21-4.3-4.3c-1-1-1-2.5 0-3.4l9.6-9.6c1-1 2.5-1 3.4 0l5.6 5.6c1 1 1 2.5 0 3.4L13 21 M22 21H7 M0 0m5 11 9 9",
    "ArrowDownToLine" => "M12 17V3 M0 0m6 11 6 6 6-6 M19 21H5",
    "HardDriveUpload" => "M0 0m16 6-4-4-4 4 M12 2v8 M4 14H20a2 2 0 0 1 2 2V20a2 2 0 0 1 -2 2H4a2 2 0 0 1 -2 -2V16a2 2 0 0 1 2 -2Z M6 18h.01 M10 18h.01",
    "FileTerminal" => "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z M14 2v4a2 2 0 0 0 2 2h4 M0 0m8 16 2-2-2-2 M12 18h4",
    "SlidersHorizontal" => "M21 4L14 4 M10 4L3 4 M21 12L12 12 M8 12L3 12 M21 20L16 20 M12 20L3 20 M14 2L14 6 M8 10L8 14 M16 18L16 22",
    "Files" => "M20 7h-3a2 2 0 0 1-2-2V2 M9 18a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h7l4 4v10a2 2 0 0 1-2 2Z M3 7.6v12.8A1.6 1.6 0 0 0 4.6 22h9.8",
    "FileSymlink" => "M0 0m10 18 3-3-3-3 M14 2v4a2 2 0 0 0 2 2h4 M4 11V4a2 2 0 0 1 2-2h9l5 5v13a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h7",
    "Box" => "M12 2L21 7V17L12 22L3 17V7Z M3 7L12 12L21 7 M12 12V22 M7.5 4.5L16.5 9.5",
    "Square" => "M5 5H19V19H5Z",
    "ArrowRightLeft" => "M0 0m16 3 4 4-4 4 M20 7H4 M0 0m8 21-4-4 4-4 M4 17h16",
}

struct Icon(&'static canvas::Path, Color);

fn stroke(tint: Color, width: f32) -> canvas::Stroke<'static> {
    canvas::Stroke::default()
        .with_width(width)
        .with_color(tint)
        .with_line_cap(canvas::LineCap::Round)
        .with_line_join(canvas::LineJoin::Round)
}

impl<M> canvas::Program<M> for Icon {
    type State = ();
    fn draw(
        &self,
        _: &(),
        r: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(r, bounds.size());
        f.scale(bounds.width.min(bounds.height) / 24.);
        f.stroke(
            self.0,
            stroke(self.1, (bounds.width * 0.086).clamp(1.25, 1.8)),
        );
        vec![f.into_geometry()]
    }
}

pub fn icon<'a, M: 'a>(name: &str, size: u16, tint: Color) -> Element<'a, M> {
    canvas(Icon(outline(name), tint))
        .width(size as f32)
        .height(size as f32)
        .into()
}

struct Mark;
impl<M> canvas::Program<M> for Mark {
    type State = ();
    fn draw(
        &self,
        _: &(),
        r: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(r, bounds.size());
        f.fill(
            &path("M40 4H86Q106 4 106 24V58Q106 78 86 78H40Q20 78 20 58V24Q20 4 40 4Z"),
            color!(0x106fe9),
        );
        f.fill(
            &path("M20 50Q45 37 68 53T106 53V60Q106 78 86 78H40Q20 78 20 58Z"),
            color!(0x1056c9),
        );
        f.stroke(
            &path("M41 24L53 35L41 46M62 47H80"),
            stroke(Color::WHITE, 5.5),
        );
        let crest = path("M7 71Q21 61 35 71T63 71T91 71T119 71");
        f.stroke(&crest, stroke(color!(0xeaf6ff), 12.));
        f.stroke(&crest, stroke(color!(0x19aab6), 4.));
        f.stroke(
            &path("M26 86Q36 80 46 86T66 86T86 86T106 86"),
            stroke(color!(0x19aab6), 4.),
        );
        vec![f.into_geometry()]
    }
}
pub fn mark<'a, M: 'a>() -> Element<'a, M> {
    canvas(Mark).width(126).height(98).into()
}
