//! Native application menu bar for Laylark Viewer.
//!
//! Mirrors RNL Desktop's Windows shortcut discipline: on Windows, the WebView handles
//! keyboard shortcuts directly (so single-key canvas bindings like `F`/`G`/`H`/`E`/`Backspace`
//! never hijack typing inside CodeMirror), and the native menu shows shortcut hints after a tab.
//! Clicking any menu item emits `"menu"` with its command ID to the frontend.

use std::collections::HashMap;
use std::sync::Mutex;

use tauri::menu::{Menu, MenuItemBuilder, MenuItemKind, Submenu, SubmenuBuilder};
use tauri::{AppHandle, Manager, State, Wry};

use crate::settings::RecentEntry;

#[derive(Default)]
pub struct MenuState {
    inner: Mutex<MenuInner>,
}

#[derive(Default)]
struct MenuInner {
    lang: String,
    recent: Vec<RecentEntry>,
    has_design: bool,
    readonly_gds: bool,
    readonly_envelope: bool,
    entries: Vec<String>,
    active_entry: Option<String>,
    items: HashMap<String, MenuItemKind<Wry>>,
}

const MEASURE_PLANNED_ITEMS: &[(&str, &str, &str)] = &[
    (
        "measure-area",
        "面积测量（未实现）",
        "Area Measurement (Planned)",
    ),
    (
        "measure-density",
        "密度测量（未实现）",
        "Density Measurement (Planned)",
    ),
    (
        "measure-conn-hl",
        "连通性高亮（未实现）",
        "Connectivity Highlight (Planned)",
    ),
    (
        "measure-conn-check",
        "连通测试（未实现）",
        "Connectivity Check (Planned)",
    ),
];

fn entry_label(name: &str, active: bool) -> String {
    if active {
        format!("✓ {name}")
    } else {
        name.to_string()
    }
}

fn normalized_entries(entries: &[String], active_entry: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(act) = active_entry
        && !act.is_empty()
        && !entries.iter().any(|e| e == act)
    {
        out.push(act.to_string());
    }
    for name in entries {
        if !name.is_empty() && !out.iter().any(|e| e == name) {
            out.push(name.clone());
        }
    }
    out
}

fn entry_item_enabled(entry_count: usize, is_active: bool) -> bool {
    entry_count > 1 && !is_active
}

fn edit_enabled(has_design: bool, readonly_gds: bool) -> bool {
    has_design && !readonly_gds
}

fn entry_empty_label(
    zh: bool,
    has_design: bool,
    readonly_gds: bool,
    readonly_envelope: bool,
    active_entry: Option<&str>,
) -> String {
    if !has_design {
        return if zh {
            "（未打开设计）"
        } else {
            "(No design open)"
        }
        .into();
    }
    if readonly_gds {
        return if zh {
            "（外部只读 GDS）"
        } else {
            "(External read-only GDS)"
        }
        .into();
    }
    if readonly_envelope {
        return if zh {
            "（只读工作区封套）"
        } else {
            "(Read-only workspace envelope)"
        }
        .into();
    }
    match active_entry {
        Some(name) if !name.is_empty() => entry_label(name, true),
        _ => if zh {
            "（单单元 / 默认入口）"
        } else {
            "(Single-cell / Default)"
        }
        .into(),
    }
}

fn is_zh(lang: &str) -> bool {
    lang.to_ascii_lowercase().starts_with("zh")
}

fn label(zh_mode: bool, zh: &str, en: &str, shortcut: Option<&str>) -> String {
    let base = if zh_mode { zh } else { en };
    #[cfg(windows)]
    {
        if let Some(key) = shortcut {
            return format!("{base}\t{key}");
        }
    }
    #[cfg(not(windows))]
    let _ = shortcut;
    base.to_string()
}

fn add_item<'a>(
    app: &'a AppHandle,
    sub: SubmenuBuilder<'a, Wry, AppHandle>,
    items: &mut HashMap<String, MenuItemKind<Wry>>,
    id: &str,
    text: String,
    enabled: bool,
    accel: Option<&str>,
) -> tauri::Result<SubmenuBuilder<'a, Wry, AppHandle>> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = MenuItemBuilder::with_id(id, text).enabled(enabled);
    #[cfg(not(windows))]
    if let Some(a) = accel {
        b = b.accelerator(a);
    }
    #[cfg(windows)]
    let _ = accel;
    let item = b.build(app)?;
    items.insert(id.to_string(), MenuItemKind::MenuItem(item.clone()));
    Ok(sub.item(&item))
}

fn build_open_submenu(
    app: &AppHandle,
    zh: bool,
    items: &mut HashMap<String, MenuItemKind<Wry>>,
) -> tauri::Result<Submenu<Wry>> {
    let mut sub = SubmenuBuilder::new(app, if zh { "打开" } else { "Open" });
    sub = add_item(
        app,
        sub,
        items,
        "open-file",
        label(zh, "打开文件…", "Open File…", Some("Ctrl+O")),
        true,
        Some("CmdOrCtrl+O"),
    )?;
    sub = add_item(
        app,
        sub,
        items,
        "open-folder",
        label(zh, "打开文件夹 / 工作区…", "Open Folder / Workspace…", None),
        true,
        None,
    )?;
    sub = add_item(
        app,
        sub,
        items,
        "open-manifest",
        label(
            zh,
            "打开清单 (TOA / 工作区封套)…",
            "Open Manifest (TOA / Workspace Envelope)…",
            None,
        ),
        true,
        None,
    )?;
    sub = sub.separator();
    sub = add_item(
        app,
        sub,
        items,
        "open-clipboard",
        label(zh, "从剪贴板加载…", "Load from Clipboard…", Some("Ctrl+Shift+V")),
        true,
        None,
    )?;
    sub.build()
}

fn build_recent_submenu(
    app: &AppHandle,
    zh: bool,
    recent: &[RecentEntry],
    items: &mut HashMap<String, MenuItemKind<Wry>>,
) -> tauri::Result<Submenu<Wry>> {
    let mut sub = SubmenuBuilder::new(app, if zh { "最近打开" } else { "Recent Files" });
    if recent.is_empty() {
        let empty = MenuItemBuilder::with_id(
            "recent-empty",
            if zh {
                "（无最近记录）"
            } else {
                "(No recent files)"
            },
        )
        .enabled(false)
        .build(app)?;
        sub = sub.item(&empty);
    } else {
        for (i, entry) in recent.iter().enumerate() {
            let text = match &entry.entry_name {
                Some(e) if !e.is_empty() => format!("{} (@entry {e})", entry.display_name),
                _ => entry.display_name.clone(),
            };
            let id = format!("recent:{i}");
            let item = MenuItemBuilder::with_id(&id, text).build(app)?;
            items.insert(id, MenuItemKind::MenuItem(item.clone()));
            sub = sub.item(&item);
        }
        sub = sub.separator();
        sub = add_item(
            app,
            sub,
            items,
            "clear-recent",
            if zh {
                "清除最近列表"
            } else {
                "Clear Recent"
            }
            .into(),
            true,
            None,
        )?;
    }
    sub.build()
}

#[allow(clippy::too_many_arguments)]
fn build_entry_submenu(
    app: &AppHandle,
    zh: bool,
    has_design: bool,
    readonly_gds: bool,
    readonly_envelope: bool,
    entries: &[String],
    active_entry: Option<&str>,
    items: &mut HashMap<String, MenuItemKind<Wry>>,
) -> tauri::Result<Submenu<Wry>> {
    let mut sub = SubmenuBuilder::new(app, if zh { "切换 @entry" } else { "Switch @entry" });
    if !has_design || readonly_gds || readonly_envelope || entries.is_empty() {
        let text = entry_empty_label(
            zh,
            has_design,
            readonly_gds,
            readonly_envelope,
            active_entry,
        );
        let empty = MenuItemBuilder::with_id("entry-empty", text)
            .enabled(false)
            .build(app)?;
        sub = sub.item(&empty);
    } else {
        let count = entries.len();
        for (i, name) in entries.iter().enumerate() {
            let is_active = active_entry == Some(name.as_str());
            let id = format!("entry:{i}");
            let item = MenuItemBuilder::with_id(&id, entry_label(name, is_active))
                .enabled(entry_item_enabled(count, is_active))
                .build(app)?;
            items.insert(id, MenuItemKind::MenuItem(item.clone()));
            sub = sub.item(&item);
        }
    }
    sub.build()
}

pub type BuiltMenu = (Menu<Wry>, HashMap<String, MenuItemKind<Wry>>);

#[allow(clippy::too_many_arguments)]
pub fn build_menu(
    app: &AppHandle,
    lang: &str,
    recent: &[RecentEntry],
    has_design: bool,
    readonly_gds: bool,
    readonly_envelope: bool,
    entries: &[String],
    active_entry: Option<&str>,
) -> tauri::Result<BuiltMenu> {
    let zh = is_zh(lang);
    let editable = edit_enabled(has_design, readonly_gds);
    let mut items = HashMap::new();
    let menu = Menu::new(app)?;

    // File menu
    let mut file = SubmenuBuilder::new(app, if zh { "文件" } else { "File" });
    let open_sub = build_open_submenu(app, zh, &mut items)?;
    file = file.item(&open_sub);
    let recent_sub = build_recent_submenu(app, zh, recent, &mut items)?;
    file = file.item(&recent_sub);
    let entry_sub = build_entry_submenu(
        app,
        zh,
        has_design,
        readonly_gds,
        readonly_envelope,
        entries,
        active_entry,
        &mut items,
    )?;
    file = file.item(&entry_sub);
    file = add_item(
        app,
        file,
        &mut items,
        "reload",
        label(zh, "重新加载", "Reload", Some("F5")),
        has_design && !readonly_envelope,
        None,
    )?;
    file = file.separator();
    file = add_item(
        app,
        file,
        &mut items,
        "export-gds",
        label(zh, "导出 GDS…", "Export GDS…", None),
        editable,
        None,
    )?;
    file = add_item(
        app,
        file,
        &mut items,
        "load-styles",
        label(zh, "导入图层样式…", "Import Layer Styles…", None),
        true,
        None,
    )?;
    file = add_item(
        app,
        file,
        &mut items,
        "run-summary",
        label(zh, "查看运行摘要…", "Run Summary…", None),
        has_design,
        None,
    )?;
    file = file.separator();
    file = add_item(
        app,
        file,
        &mut items,
        "cache-settings",
        label(zh, "缓存与内存设置…", "Cache & Memory Settings…", None),
        true,
        None,
    )?;
    file = add_item(
        app,
        file,
        &mut items,
        "connect-agent",
        label(zh, "连接 Agent…", "Connect to Agent…", None),
        true,
        None,
    )?;
    #[cfg(windows)]
    {
        file = add_item(
            app,
            file,
            &mut items,
            "file-associations",
            label(zh, "文件关联…", "File Associations…", None),
            true,
            None,
        )?;
    }
    file = file.separator();
    file = add_item(
        app,
        file,
        &mut items,
        "exit",
        label(zh, "退出", "Exit", Some("Alt+F4")),
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    menu.append(&file.build()?)?;

    // Edit menu
    let mut edit = SubmenuBuilder::new(app, if zh { "编辑" } else { "Edit" });
    #[cfg(target_os = "macos")]
    {
        use tauri::menu::PredefinedMenuItem;
        for pre in [
            PredefinedMenuItem::undo(app, None)?,
            PredefinedMenuItem::redo(app, None)?,
            PredefinedMenuItem::cut(app, None)?,
            PredefinedMenuItem::copy(app, None)?,
            PredefinedMenuItem::paste(app, None)?,
            PredefinedMenuItem::select_all(app, None)?,
        ] {
            edit = edit.item(&pre);
        }
        edit = edit.separator();
    }
    edit = add_item(
        app,
        edit,
        &mut items,
        "edit-source",
        label(zh, "编辑源码", "Edit Source", Some("Ctrl+Q")),
        editable,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "apply-edit",
        label(
            zh,
            "应用并退出编辑",
            "Apply and Exit Editing",
            Some("Ctrl+Enter"),
        ),
        editable,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "save-file",
        label(zh, "保存源码", "Save Source", Some("Ctrl+S")),
        editable,
        Some("CmdOrCtrl+S"),
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "discard-changes",
        label(
            zh,
            "放弃更改",
            "Discard Changes",
            Some("Ctrl+Shift+Backspace"),
        ),
        editable,
        None,
    )?;
    edit = edit.separator();
    edit = add_item(
        app,
        edit,
        &mut items,
        "find-source",
        label(zh, "在源码中查找…", "Find in Source…", Some("Ctrl+F")),
        editable,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "goto-line",
        label(zh, "跳转到行…", "Go to Line…", Some("Ctrl+G")),
        editable,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "find-layout",
        label(zh, "在版图中查找", "Find in Layout", None),
        editable,
        None,
    )?;
    edit = edit.separator();
    edit = add_item(
        app,
        edit,
        &mut items,
        "descend-inplace",
        label(zh, "原地进入单元", "Descend in Place", Some("X")),
        has_design,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "descend-cell",
        label(zh, "进入选中单元", "Descend into Cell", Some("Shift+X")),
        has_design,
        None,
    )?;
    edit = add_item(
        app,
        edit,
        &mut items,
        "ascend-cell",
        label(zh, "返回上一级", "Return to Parent Level", Some("Shift+B")),
        has_design,
        None,
    )?;
    menu.append(&edit.build()?)?;

    // View menu
    let mut view = SubmenuBuilder::new(app, if zh { "视图" } else { "View" });
    view = add_item(
        app,
        view,
        &mut items,
        "fit",
        label(zh, "适应窗口", "Fit to Window", Some("F")),
        has_design,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "zoom-in",
        label(zh, "放大", "Zoom In", Some("Ctrl++")),
        has_design,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "zoom-out",
        label(zh, "缩小", "Zoom Out", Some("Ctrl+-")),
        has_design,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "toggle-minimal",
        label(zh, "极简模式", "Minimal Mode", Some("M")),
        true,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "pick-mode",
        label(
            zh,
            "切换穿透 / 层次选择",
            "Toggle Through / Level Pick",
            Some("H"),
        ),
        has_design,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "layer-pick-toggle",
        label(
            zh,
            "拾取层",
            "Pick Layers",
            Some(if zh { "Shift+右键" } else { "Shift+Right-click" }),
        ),
        has_design,
        None,
    )?;

    let mut depth_sub = SubmenuBuilder::new(app, if zh { "显示层次" } else { "Display Depth" });
    depth_sub = add_item(
        app,
        depth_sub,
        &mut items,
        "depth-all",
        label(zh, "全部", "All", None),
        true,
        None,
    )?;
    depth_sub = depth_sub.separator();
    for d in 0..=3 {
        let id = format!("depth-{d}");
        depth_sub = add_item(app, depth_sub, &mut items, &id, d.to_string(), true, None)?;
    }
    depth_sub = depth_sub.separator();
    depth_sub = add_item(
        app,
        depth_sub,
        &mut items,
        "depth-custom",
        label(zh, "自定义…", "Custom…", None),
        true,
        None,
    )?;
    view = view.item(&depth_sub.build()?);

    view = view.separator();
    view = add_item(
        app,
        view,
        &mut items,
        "layers-all",
        label(zh, "显示全部图层", "Show All Layers", Some("Shift+A")),
        has_design,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "layers-none",
        label(zh, "隐藏全部图层", "Hide All Layers", Some("Ctrl+A")),
        has_design,
        None,
    )?;

    view = view.separator();

    let mut render_sub = SubmenuBuilder::new(app, if zh { "渲染模式" } else { "Render Mode" });
    render_sub = add_item(
        app,
        render_sub,
        &mut items,
        "render-0",
        label(zh, "自动", "Auto", None),
        true,
        None,
    )?;
    render_sub = add_item(
        app,
        render_sub,
        &mut items,
        "render-1",
        label(zh, "矢量", "Vectors", None),
        true,
        None,
    )?;
    render_sub = add_item(
        app,
        render_sub,
        &mut items,
        "render-2",
        label(zh, "位图覆盖", "Bitmap coverage", None),
        true,
        None,
    )?;
    view = view.item(&render_sub.build()?);

    let mut grid_sub = SubmenuBuilder::new(
        app,
        if zh {
            "网格与原点"
        } else {
            "Grid & Origin"
        },
    );
    grid_sub = add_item(
        app,
        grid_sub,
        &mut items,
        "grid-show",
        label(zh, "显示网格", "Show Grid", Some("G")),
        true,
        None,
    )?;
    grid_sub = add_item(
        app,
        grid_sub,
        &mut items,
        "axes-show",
        label(zh, "显示坐标轴", "Show Axes", None),
        true,
        None,
    )?;
    grid_sub = add_item(
        app,
        grid_sub,
        &mut items,
        "origin-show",
        label(zh, "显示原点标记", "Show Origin Marker", None),
        true,
        None,
    )?;
    grid_sub = grid_sub.separator();
    grid_sub = add_item(
        app,
        grid_sub,
        &mut items,
        "grid-settings",
        label(zh, "网格与原点设置…", "Grid & Origin Settings…", None),
        true,
        None,
    )?;
    view = view.item(&grid_sub.build()?);

    view = add_item(
        app,
        view,
        &mut items,
        "dim-settings",
        label(zh, "暗淡效果…", "Dimming Effects…", None),
        true,
        None,
    )?;

    view = add_item(
        app,
        view,
        &mut items,
        "color-scheme",
        label(zh, "配色方案…", "Color Scheme…", None),
        true,
        None,
    )?;

    let mut canvas_sub = SubmenuBuilder::new(
        app,
        if zh {
            "画布背景"
        } else {
            "Canvas Background"
        },
    );
    canvas_sub = add_item(
        app,
        canvas_sub,
        &mut items,
        "canvas-light",
        label(zh, "白色", "Light", None),
        true,
        None,
    )?;
    canvas_sub = add_item(
        app,
        canvas_sub,
        &mut items,
        "canvas-dark",
        label(zh, "黑色", "Dark", None),
        true,
        None,
    )?;
    view = view.item(&canvas_sub.build()?);

    let mut theme_sub = SubmenuBuilder::new(app, if zh { "界面主题" } else { "UI Theme" });
    theme_sub = add_item(
        app,
        theme_sub,
        &mut items,
        "ui-light",
        label(zh, "浅色", "Light", None),
        true,
        None,
    )?;
    theme_sub = add_item(
        app,
        theme_sub,
        &mut items,
        "ui-dark",
        label(zh, "深色", "Dark", None),
        true,
        None,
    )?;
    theme_sub = add_item(
        app,
        theme_sub,
        &mut items,
        "ui-system",
        label(zh, "跟随系统", "System", None),
        true,
        None,
    )?;
    view = view.item(&theme_sub.build()?);

    let mut lang_sub = SubmenuBuilder::new(app, if zh { "语言 (Language)" } else { "Language" });
    lang_sub = add_item(
        app,
        lang_sub,
        &mut items,
        "lang-zh",
        "中文".into(),
        true,
        None,
    )?;
    lang_sub = add_item(
        app,
        lang_sub,
        &mut items,
        "lang-en",
        "English".into(),
        true,
        None,
    )?;
    view = view.item(&lang_sub.build()?);

    view = view.separator();
    view = add_item(
        app,
        view,
        &mut items,
        "left-dock",
        label(zh, "左侧栏", "Left Sidebar", Some("Ctrl+B")),
        true,
        None,
    )?;
    view = add_item(
        app,
        view,
        &mut items,
        "right-dock",
        label(zh, "右侧栏", "Right Sidebar", Some("Ctrl+Shift+B")),
        true,
        None,
    )?;

    let mut panels_sub = SubmenuBuilder::new(app, if zh { "侧边面板" } else { "Side Panels" });
    let panel_defs = [
        ("panel-1", "资源库", "Library", "1"),
        ("panel-2", "源码", "Source", "2"),
        ("panel-3", "层次", "Hierarchy", "3"),
        ("panel-4", "图层", "Layers", "4"),
        ("panel-5", "检查器", "Inspector", "5"),
        ("panel-6", "断言", "Assertions", "6"),
    ];
    for (id, zh_name, en_name, key) in panel_defs {
        panels_sub = add_item(
            app,
            panels_sub,
            &mut items,
            id,
            label(zh, zh_name, en_name, Some(key)),
            true,
            None,
        )?;
    }
    view = view.item(&panels_sub.build()?);
    menu.append(&view.build()?)?;

    // Measure menu
    let mut measure = SubmenuBuilder::new(app, if zh { "测量" } else { "Measure" });
    measure = add_item(
        app,
        measure,
        &mut items,
        "ruler-toggle",
        label(zh, "标尺", "Ruler", Some("K")),
        has_design,
        None,
    )?;
    measure = add_item(
        app,
        measure,
        &mut items,
        "ruler-clear",
        label(zh, "清除所有标尺", "Clear All Rulers", Some("Shift+K")),
        has_design,
        None,
    )?;
    measure = measure.separator();
    for &(id, zh_name, en_name) in MEASURE_PLANNED_ITEMS {
        measure = add_item(
            app,
            measure,
            &mut items,
            id,
            label(zh, zh_name, en_name, None),
            false,
            None,
        )?;
    }
    menu.append(&measure.build()?)?;

    // Help menu
    let mut help = SubmenuBuilder::new(app, if zh { "帮助" } else { "Help" });
    help = add_item(
        app,
        help,
        &mut items,
        "shortcuts",
        label(zh, "快捷键…", "Keyboard Shortcuts…", Some("?")),
        true,
        None,
    )?;
    help = help.separator();
    help = add_item(
        app,
        help,
        &mut items,
        "check-updates",
        label(zh, "检查更新…", "Check for Updates…", None),
        true,
        None,
    )?;
    help = add_item(
        app,
        help,
        &mut items,
        "about",
        label(zh, "关于 Laylark Viewer…", "About Laylark Viewer…", None),
        true,
        None,
    )?;
    menu.append(&help.build()?)?;

    Ok((menu, items))
}

pub fn initial_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let recent = app.state::<crate::settings::Settings>().recent(app);
    let (menu, items) = build_menu(app, "en", &recent, false, false, false, &[], None)?;
    if let Ok(mut guard) = app.state::<MenuState>().inner.lock() {
        guard.lang = "en".into();
        guard.recent = recent;
        guard.has_design = false;
        guard.readonly_gds = false;
        guard.readonly_envelope = false;
        guard.entries.clear();
        guard.active_entry = None;
        guard.items = items;
    }
    Ok(menu)
}

pub fn refresh_recent(app: &AppHandle, recent: &[RecentEntry]) {
    let state = app.state::<MenuState>();
    let (lang, has_design, readonly_gds, readonly_envelope, entries, active_entry) = {
        let mut guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.recent = recent.to_vec();
        (
            guard.lang.clone(),
            guard.has_design,
            guard.readonly_gds,
            guard.readonly_envelope,
            guard.entries.clone(),
            guard.active_entry.clone(),
        )
    };
    if let Ok((menu, items)) = build_menu(
        app,
        &lang,
        recent,
        has_design,
        readonly_gds,
        readonly_envelope,
        &entries,
        active_entry.as_deref(),
    ) {
        let _ = app.set_menu(menu);
        if let Ok(mut guard) = state.inner.lock() {
            guard.items = items;
        }
    }
}

pub fn recent_path_by_index(app: &AppHandle, idx: usize) -> Option<RecentEntry> {
    let state = app.state::<MenuState>();
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.recent.get(idx).cloned()
}

pub fn entry_name_by_index(app: &AppHandle, idx: usize) -> Option<String> {
    let state = app.state::<MenuState>();
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.entries.get(idx).cloned()
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn sync_menu(
    app: AppHandle,
    state: State<'_, MenuState>,
    lang: String,
    has_design: bool,
    entries: Option<Vec<String>>,
    active_entry: Option<String>,
    readonly_gds: Option<bool>,
    readonly_envelope: Option<bool>,
) -> Result<(), String> {
    let (recent, cur_readonly_gds, cur_readonly_env, cur_entries, cur_active) = {
        let mut guard = state.inner.lock().map_err(|e| e.to_string())?;
        guard.lang = lang.clone();
        guard.has_design = has_design;
        guard.readonly_gds = has_design && readonly_gds.unwrap_or(false);
        guard.readonly_envelope = has_design && readonly_envelope.unwrap_or(false);
        if !has_design || guard.readonly_gds || guard.readonly_envelope {
            guard.entries.clear();
            guard.active_entry = None;
        } else if let Some(list) = entries {
            guard.entries = normalized_entries(&list, active_entry.as_deref());
            guard.active_entry = active_entry;
        } else if active_entry.is_some() {
            guard.entries = normalized_entries(&guard.entries, active_entry.as_deref());
            guard.active_entry = active_entry;
        }
        (
            guard.recent.clone(),
            guard.readonly_gds,
            guard.readonly_envelope,
            guard.entries.clone(),
            guard.active_entry.clone(),
        )
    };
    let (menu, items) = build_menu(
        &app,
        &lang,
        &recent,
        has_design,
        cur_readonly_gds,
        cur_readonly_env,
        &cur_entries,
        cur_active.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    app.set_menu(menu).map_err(|e| e.to_string())?;
    let mut guard = state.inner.lock().map_err(|e| e.to_string())?;
    guard.items = items;
    Ok(())
}

#[tauri::command]
pub fn set_menu_enabled(state: State<'_, MenuState>, id: String, enabled: bool) {
    let guard = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(MenuItemKind::MenuItem(item)) = guard.items.get(&id) {
        let _ = item.set_enabled(enabled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_formats_shortcuts_on_windows_and_entry_labels() {
        assert!(is_zh("zh-CN"));
        assert!(!is_zh("en"));
        assert_eq!(entry_label("sky_ota2", true), "✓ sky_ota2");
        assert_eq!(entry_label("sky", false), "sky");

        #[cfg(windows)]
        {
            assert_eq!(
                label(true, "显示全部图层", "Show All Layers", Some("Shift+A")),
                "显示全部图层\tShift+A"
            );
            assert_eq!(
                label(false, "隐藏全部图层", "Hide All Layers", Some("Ctrl+A")),
                "Hide All Layers\tCtrl+A"
            );
            assert_eq!(label(true, "标尺", "Ruler", Some("K")), "标尺\tK");
            assert_eq!(
                label(false, "清除所有标尺", "Clear All Rulers", Some("Shift+K")),
                "Clear All Rulers\tShift+K"
            );
            assert_eq!(
                label(false, "暗淡效果…", "Dimming Effects…", None),
                "Dimming Effects…"
            );
        }
    }

    #[test]
    fn private_active_entry_is_prepended_and_enables_switching_to_other_entries() {
        let list = normalized_entries(&["other".into()], Some("_main"));
        assert_eq!(list, vec!["_main".to_string(), "other".to_string()]);
        assert!(!entry_item_enabled(list.len(), true));
        assert!(entry_item_enabled(list.len(), false));

        // Single entry remains disabled; duplicate active entry is not duplicated.
        let single = normalized_entries(&["only".into()], Some("only"));
        assert_eq!(single, vec!["only".to_string()]);
        assert!(!entry_item_enabled(single.len(), true));
        assert!(!entry_item_enabled(single.len(), false));
    }

    #[test]
    fn measure_and_view_menu_items_preserve_ordering_and_no_win32_accelerators() {
        assert_eq!(
            MEASURE_PLANNED_ITEMS
                .iter()
                .map(|(id, _, _)| *id)
                .collect::<Vec<_>>(),
            vec![
                "measure-area",
                "measure-density",
                "measure-conn-hl",
                "measure-conn-check"
            ]
        );
        let src = include_str!("menu.rs");
        let file_idx = src.find("// File menu").expect("File menu marker");
        let edit_idx = src.find("// Edit menu").expect("Edit menu marker");
        let view_idx = src.find("// View menu").expect("View menu marker");
        let measure_idx = src.find("// Measure menu").expect("Measure menu marker");
        let help_idx = src.find("// Help menu").expect("Help menu marker");
        assert!(
            file_idx < edit_idx && view_idx < measure_idx && measure_idx < help_idx,
            "Measure menu must sit between View and Help"
        );
        let fa_idx = src
            .find("\"file-associations\"")
            .expect("file-associations menu item");
        assert!(
            fa_idx > file_idx && fa_idx < edit_idx,
            "file-associations must be placed inside the File menu"
        );
        let fa_prefix = &src[file_idx..fa_idx];
        let win_cfg = fa_prefix
            .rfind("#[cfg(windows)]")
            .expect("file-associations must be gated by #[cfg(windows)]");
        assert!(
            !fa_prefix[win_cfg..].contains(")?;"),
            "#[cfg(windows)] must directly guard the file-associations menu item"
        );
        #[cfg(windows)]
        assert!(fa_idx > 0);
        #[cfg(not(windows))]
        assert!(fa_prefix[win_cfg..].contains("#[cfg(windows)]"));
        let cu_idx = src.find("\"check-updates\"").expect("check-updates menu item");
        let about_idx = src.find("\"about\"").expect("about menu item");
        assert!(
            cu_idx > help_idx && cu_idx < about_idx,
            "check-updates must sit in the Help menu directly above about"
        );
        for id in [
            "open-folder",
            "open-manifest",
            "open-clipboard",
            "layer-pick-toggle",
            "layers-all",
            "layers-none",
            "dim-settings",
            "cache-settings",
            "connect-agent",
            "file-associations",
            "check-updates",
            "ruler-toggle",
            "ruler-clear",
        ] {
            let needle = format!("\"{id}\"");
            let pos = src.find(&needle).unwrap_or_else(|| panic!("missing {id}"));
            let end = src[pos..]
                .find(")?;")
                .unwrap_or_else(|| panic!("unterminated add_item for {id}"));
            let call_tail = src[pos..pos + end].trim_end();
            assert!(
                call_tail.ends_with("None,") || call_tail.ends_with("None"),
                "{id} must pass accel = None so it never steals shortcuts from CodeMirror"
            );
        }
        let open_sub_idx = src
            .find("let open_sub = build_open_submenu")
            .expect("File menu must mount Open submenu first");
        let recent_sub_idx = src
            .find("let recent_sub = build_recent_submenu")
            .expect("Recent submenu marker");
        assert!(
            file_idx < open_sub_idx && open_sub_idx < recent_sub_idx && recent_sub_idx < edit_idx,
            "Open submenu must appear first in File menu ahead of Recent Files"
        );
        let prod_src = &src[..src.find("#[cfg(test)]").expect("tests module")];
        assert!(
            !prod_src.contains("\"open-url\""),
            "Desktop stays strictly offline and must never expose open-url"
        );
    }

    #[test]
    fn readonly_gds_disables_edit_and_export_and_labels_entry_submenu() {
        assert!(edit_enabled(true, false));
        assert!(!edit_enabled(true, true));
        assert!(!edit_enabled(false, false));
        assert!(!edit_enabled(false, true));

        assert_eq!(
            entry_empty_label(true, true, true, false, None),
            "（外部只读 GDS）"
        );
        assert_eq!(
            entry_empty_label(false, true, true, false, None),
            "(External read-only GDS)"
        );
        assert_eq!(
            entry_empty_label(true, true, false, true, None),
            "（只读工作区封套）"
        );
        assert_eq!(
            entry_empty_label(false, true, false, true, None),
            "(Read-only workspace envelope)"
        );
        assert_eq!(
            entry_empty_label(true, false, false, false, None),
            "（未打开设计）"
        );
        assert_eq!(
            entry_empty_label(false, false, false, false, None),
            "(No design open)"
        );

        let src = include_str!("menu.rs");
        for id in [
            "export-gds",
            "edit-source",
            "apply-edit",
            "save-file",
            "discard-changes",
            "find-source",
            "goto-line",
            "find-layout",
        ] {
            let needle = format!("\"{id}\"");
            let pos = src.find(&needle).unwrap_or_else(|| panic!("missing {id}"));
            let end = src[pos..]
                .find(")?;")
                .unwrap_or_else(|| panic!("unterminated add_item for {id}"));
            let snippet = &src[pos..pos + end];
            assert!(
                snippet.contains("editable,"),
                "{id} must gate enabled state via `editable` so readonly_gds disables it"
            );
        }
    }
}
