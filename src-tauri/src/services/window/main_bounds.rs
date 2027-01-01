//! 主窗口的大小和位置：第一次按屏幕工作区（去掉任务栏）取合适大小并居中，
//! 之后恢复上次的位置和大小；显示器变了也不会跑到屏幕外。
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

use crate::infrastructure::persistence::tauri_store::{get_store_key, keys, set_store_key};

/// 默认大小，也是首次启动时的上限（逻辑像素）
pub const DEFAULT_SIZE: (f64, f64) = (1438.0, 828.0);
const MIN_SIZE: (f64, f64) = (1038.0, 688.0);
/// 首次启动最多占工作区的比例
const FIRST_RUN_RATIO: f64 = 0.9;
/// 标题栏至少露出这么多（逻辑像素）才算拖得动
const VISIBLE_TITLE: (f64, f64) = (160.0, 32.0);
/// 拖动窗口时事件很密，停下来这么久才保存
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// 上次要求最大化，等窗口真正显示时再做（隐藏的窗口最大化会闪一下）
static MAXIMIZE_ON_SHOW: AtomicBool = AtomicBool::new(false);
static CHANGES: AtomicU64 = AtomicU64::new(0);
/// 这次启动时软件自己居中放的位置。用户没动过就不算“上次的位置”，否则换分辨率后不会重新居中
static AUTO_PLACED: Mutex<Option<SavedBounds>> = Mutex::new(None);

/// 位置用物理像素（多块屏幕缩放不同时逻辑坐标对不上），大小用逻辑像素（换了缩放看起来一样大）
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct SavedBounds {
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    #[serde(default)]
    maximized: bool,
}

/// 一块屏幕的工作区（物理像素）
#[derive(Debug, Clone, Copy, PartialEq)]
struct WorkArea {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// 物理像素；取不到屏幕信息时为 None，用系统居中
    rect: Option<(i32, i32, u32, u32)>,
    /// 逻辑像素；小屏幕上会比默认的最小尺寸小，否则窗口比屏幕还大
    pub min_size: (f64, f64),
    centered: bool,
    maximized: bool,
}

/// 决定这次启动放在哪里、多大
pub fn placement(app: &AppHandle) -> Placement {
    let area = |monitor: &tauri::Monitor| {
        let rect = monitor.work_area();
        WorkArea {
            x: f64::from(rect.position.x),
            y: f64::from(rect.position.y),
            width: f64::from(rect.size.width),
            height: f64::from(rect.size.height),
            scale: monitor.scale_factor(),
        }
    };
    // 主屏排第一：找不到上次的屏幕时用它
    let primary = app.primary_monitor().ok().flatten().as_ref().map(area);
    let mut areas: Vec<WorkArea> = primary.into_iter().collect();
    areas.extend(app.available_monitors().unwrap_or_default().iter().map(area));

    let remember = get_store_key(app, "general")
        .and_then(|general| general.get("rememberWindowPosition")?.as_bool())
        .unwrap_or(true);
    let saved = if remember { load(app) } else { None };
    place(saved, &areas)
}

fn load(app: &AppHandle) -> Option<SavedBounds> {
    serde_json::from_value(get_store_key(app, keys::MAIN_WINDOW_BOUNDS)?).ok()
}

fn place(saved: Option<SavedBounds>, areas: &[WorkArea]) -> Placement {
    let saved = saved.filter(|saved| saved.width >= 1.0 && saved.height >= 1.0);
    let Some(primary) = areas.first() else {
        return Placement { rect: None, min_size: MIN_SIZE, centered: true, maximized: false };
    };
    // 上次所在的屏幕：和窗口重叠最多的那块
    let restored = saved.and_then(|saved| {
        areas
            .iter()
            .map(|area| (area, overlap(&saved, area)))
            .filter(|(_, overlap)| *overlap > 0.0)
            .max_by(|left, right| left.1.total_cmp(&right.1))
            .map(|(area, _)| (saved, area))
    });
    let area = restored.map_or(primary, |(_, area)| area);
    let available = (area.width / area.scale, area.height / area.scale);
    let min_size = (MIN_SIZE.0.min(available.0), MIN_SIZE.1.min(available.1));

    // 上次的屏幕已经拔掉时，大小照旧，位置回到主屏中间
    let wanted = saved.map_or(
        (
            DEFAULT_SIZE.0.min(available.0 * FIRST_RUN_RATIO),
            DEFAULT_SIZE.1.min(available.1 * FIRST_RUN_RATIO),
        ),
        |saved| (saved.width, saved.height),
    );
    let width = (wanted.0.max(min_size.0).min(available.0) * area.scale).min(area.width);
    let height = (wanted.1.max(min_size.1).min(available.1) * area.scale).min(area.height);

    let (x, y) = match restored {
        Some((saved, _)) => {
            let (x, y) = (f64::from(saved.x), f64::from(saved.y));
            if title_visible(x, y, width, areas) {
                (x, y)
            } else {
                (
                    x.clamp(area.x, area.x + area.width - width),
                    y.clamp(area.y, area.y + area.height - height),
                )
            }
        }
        None => (area.x + (area.width - width) / 2.0, area.y + (area.height - height) / 2.0),
    };
    Placement {
        rect: Some((x.round() as i32, y.round() as i32, width.round() as u32, height.round() as u32)),
        min_size,
        centered: restored.is_none(),
        maximized: saved.is_some_and(|saved| saved.maximized),
    }
}

fn overlap(saved: &SavedBounds, area: &WorkArea) -> f64 {
    let (x, y) = (f64::from(saved.x), f64::from(saved.y));
    let (width, height) = (saved.width * area.scale, saved.height * area.scale);
    let across = (x + width).min(area.x + area.width) - x.max(area.x);
    let down = (y + height).min(area.y + area.height) - y.max(area.y);
    across.max(0.0) * down.max(0.0)
}

/// 标题栏有足够一段在某块屏幕里，用户才拖得回来
fn title_visible(x: f64, y: f64, width: f64, areas: &[WorkArea]) -> bool {
    areas.iter().any(|area| {
        let across = (x + width).min(area.x + area.width) - x.max(area.x);
        across >= VISIBLE_TITLE.0 * area.scale
            && y >= area.y
            && y + VISIBLE_TITLE.1 * area.scale <= area.y + area.height
    })
}

/// 窗口刚创建、还没显示时调用
pub fn apply(window: &WebviewWindow, placement: &Placement) {
    MAXIMIZE_ON_SHOW.store(placement.maximized, Ordering::Release);
    let Some((x, y, width, height)) = placement.rect else { return };
    // 先移动再改大小：移到缩放不同的屏幕时系统会按比例改一次大小
    let moved = window.set_position(PhysicalPosition::new(x, y));
    let mut done = moved.and_then(|()| window.set_size(PhysicalSize::new(width, height)));
    if placement.centered && done.is_ok() {
        // 窗口左右各有一条看不见的阴影边，位置是从阴影边算的
        let shadow = window.outer_size().map_or(0, |outer| outer.width.saturating_sub(width) / 2);
        done = window.set_position(PhysicalPosition::new(x - shadow as i32, y));
    }
    if let Err(error) = done {
        log::warn!("cannot place the main window: {error}");
    }
    if placement.centered {
        *AUTO_PLACED.lock().unwrap_or_else(|error| error.into_inner()) = current(window);
    }
}

/// 窗口现在的位置和大小（没最大化时）
fn current(window: &WebviewWindow) -> Option<SavedBounds> {
    let position = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    let scale = window.scale_factor().ok()?;
    Some(SavedBounds {
        x: position.x,
        y: position.y,
        width: f64::from(size.width) / scale,
        height: f64::from(size.height) / scale,
        maximized: false,
    })
}

/// 显示主窗口（所有显示主窗口的地方都走这里）
pub fn show(window: &WebviewWindow) -> tauri::Result<()> {
    if MAXIMIZE_ON_SHOW.swap(false, Ordering::AcqRel) {
        window.maximize()?;
    }
    window.show()
}

/// 主窗口动过：停下来再保存
pub fn changed(app: &AppHandle) {
    let change = CHANGES.fetch_add(1, Ordering::AcqRel) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SAVE_DELAY).await;
        if CHANGES.load(Ordering::Acquire) == change {
            save(&app);
        }
    });
}

/// 记下现在的位置和大小。隐藏、最小化时的坐标没有意义，不记；最大化时保留还原后的大小
pub fn save(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    if !window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(true) {
        return;
    }
    let previous = load(app);
    let auto_placed = *AUTO_PLACED.lock().unwrap_or_else(|error| error.into_inner());
    let next = if window.is_maximized().unwrap_or(false) {
        previous.or(auto_placed).map(|bounds| SavedBounds { maximized: true, ..bounds })
    } else {
        current(&window)
    };
    let Some(next) = next else { return };
    if previous == Some(next) || (auto_placed == Some(next) && !previous.is_some_and(|last| last.maximized)) {
        return;
    }
    let result = serde_json::to_value(next)
        .map_err(|error| error.to_string())
        .and_then(|value| set_store_key(app, keys::MAIN_WINDOW_BOUNDS, value));
    if let Err(error) = result {
        log::warn!("cannot remember the main window position: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: WorkArea =
        WorkArea { x: 0.0, y: 0.0, width: 1920.0, height: 1020.0, scale: 1.25 };
    const RIGHT: WorkArea =
        WorkArea { x: 1920.0, y: 0.0, width: 2560.0, height: 1400.0, scale: 1.0 };

    fn saved(x: i32, y: i32, width: f64, height: f64) -> SavedBounds {
        SavedBounds { x, y, width, height, maximized: false }
    }

    fn inside(placement: &Placement, area: WorkArea) -> bool {
        let (x, y, width, height) = placement.rect.unwrap();
        f64::from(x) >= area.x
            && f64::from(y) >= area.y
            && f64::from(x) + f64::from(width) <= area.x + area.width
            && f64::from(y) + f64::from(height) <= area.y + area.height
    }

    #[test]
    fn the_first_start_fits_the_work_area_and_is_centered() {
        let placement = place(None, &[LAPTOP]);
        assert_eq!(placement.rect, Some((96, 51, 1728, 918)));
        // 大屏幕保持原来的默认大小
        assert_eq!(place(None, &[RIGHT]).rect.map(|rect| (rect.2, rect.3)), Some((1438, 828)));
    }

    #[test]
    fn small_screens_never_get_a_window_larger_than_the_screen() {
        for (width, height, scale) in [(1366.0, 728.0, 1.0), (1280.0, 672.0, 1.0), (1920.0, 1020.0, 2.0)] {
            let area = WorkArea { x: 0.0, y: 0.0, width, height, scale };
            let placement = place(None, &[area]);
            assert!(inside(&placement, area), "{area:?} {placement:?}");
            assert!(placement.min_size.0 * scale <= width && placement.min_size.1 * scale <= height);
        }
    }

    #[test]
    fn the_last_position_and_size_come_back() {
        let placement = place(Some(saved(100, 80, 1100.0, 700.0)), &[LAPTOP, RIGHT]);
        assert_eq!(placement.rect, Some((100, 80, 1375, 875)));
        // 在第二块屏幕上，按那块屏幕的缩放算
        let placement = place(Some(saved(2000, 100, 1100.0, 700.0)), &[LAPTOP, RIGHT]);
        assert_eq!(placement.rect, Some((2000, 100, 1100, 700)));
        // 有意拖出屏幕一部分也照旧
        let placement = place(Some(saved(-300, 80, 1100.0, 700.0)), &[LAPTOP]);
        assert_eq!(placement.rect.unwrap().0, -300);
    }

    #[test]
    fn a_window_that_would_be_off_screen_is_brought_back() {
        // 第二块屏幕拔掉了：回主屏中间，大小照旧
        let placement = place(Some(saved(2000, 100, 1100.0, 700.0)), &[LAPTOP]);
        assert!(inside(&placement, LAPTOP));
        assert_eq!(placement.rect.map(|rect| (rect.2, rect.3)), Some((1375, 875)));
        // 标题栏在屏幕上方外面，或只剩一条边
        for (x, y) in [(100, -200), (1900, 80), (100, 1010)] {
            assert!(inside(&place(Some(saved(x, y, 1100.0, 700.0)), &[LAPTOP]), LAPTOP), "{x},{y}");
        }
        // 换成小屏幕：缩小到放得下
        let small = WorkArea { x: 0.0, y: 0.0, width: 1280.0, height: 680.0, scale: 1.0 };
        let placement = place(Some(saved(0, 0, 1438.0, 828.0)), &[small]);
        assert_eq!(placement.rect, Some((0, 0, 1280, 680)));
    }

    #[test]
    fn maximized_is_remembered_with_the_size_to_restore_to() {
        let last = SavedBounds { maximized: true, ..saved(100, 80, 1100.0, 700.0) };
        let placement = place(Some(last), &[LAPTOP]);
        assert!(placement.maximized);
        assert_eq!(placement.rect, Some((100, 80, 1375, 875)));
    }

    #[test]
    fn broken_values_and_missing_monitors_fall_back_to_the_defaults() {
        assert_eq!(place(Some(saved(5, 5, 0.0, -3.0)), &[LAPTOP]), place(None, &[LAPTOP]));
        assert_eq!(place(None, &[]).rect, None);
    }
}
