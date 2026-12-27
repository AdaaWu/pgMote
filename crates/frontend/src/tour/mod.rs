//! 新手教學：逐步亮起畫面上的元素，旁邊用泡泡說明
//! - 各章在第一次出現時自動開始（進到某頁，或某個元素第一次出現）
//! - 完整導覽把全部章節串起來，需要時自動切頁、點開連線或物件
//! - 頂列「新手教學」打開教學目錄，可繼續完整導覽或重看任一章

mod pages;
mod server;
mod workspace;

use crate::i18n::{t, tf};
use leptos::{ev, prelude::*};
use pgmote_shared::Permission;
use wasm_bindgen::JsCast;

use crate::{
    ctx::{can, ctx, navigate},
    pages::shell::page_allowed,
    ui::Modal,
};

/// 顯示這一步之前先做的事；只做開頁、點開這類不改資料的動作
pub enum Act {
    None,
    /// 切到這個頁面
    Go(&'static str),
    /// 點第一個符合選擇器的元素，例如開啟連線、展開物件
    Click(&'static str),
}

/// 教學的一步；target 是元素的 data-tour 值，空字串表示畫面中央的說明
pub struct Step {
    pub target: &'static str,
    pub title: &'static str,
    pub body: &'static str,
    pub act: Act,
}

/// 什麼時候自動開始
pub enum Trigger {
    /// 進到這個頁面
    Route(&'static str),
    /// 畫面上第一次出現符合選擇器的元素
    Seen(&'static str),
}

/// 一章教學
pub struct TourDef {
    pub key: &'static str,
    pub title: &'static str,
    /// 這章所在的頁面，開始時先切過去
    pub page: &'static str,
    pub trigger: Trigger,
    pub steps: &'static [Step],
}

/// 教的是要有權限才看得到的分頁或按鈕時，沒有權限就不列
fn tour_allowed(key: &str) -> bool {
    match key {
        "srv-ops" => can(Permission::ServerOps),
        "ws-ai" => can(Permission::Ai),
        "srv-remote" | "ws-access" => can(Permission::HbaApply),
        _ => true,
    }
}

/// 完整導覽的章節順序；目前帳號看不到的頁不列
fn chapters() -> Vec<&'static TourDef> {
    let mut all: Vec<&'static TourDef> = vec![&pages::MAIN];
    all.extend(workspace::CHAPTERS.iter().copied());
    all.extend([&pages::BACKUPS, &pages::FILES, &pages::BATCH, &pages::CLOUD, &pages::JOBS, &pages::SERVER]);
    all.extend(server::CHAPTERS.iter().copied());
    all.extend([&pages::ERD, &pages::COMPARE, &pages::TERMINAL, &pages::DEBUGGER, &pages::AUDIT, &pages::USERS]);
    all.retain(|def| page_allowed(def.page) && tour_allowed(def.key));
    all
}

const DONE_PREFIX: &str = "pgmote.tour.";
const FULL_KEY: &str = "pgmote.tour-full";

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn is_done(key: &str) -> bool {
    storage().and_then(|s| s.get_item(&format!("{DONE_PREFIX}{key}")).ok().flatten()).is_some()
}

fn mark_done(key: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(&format!("{DONE_PREFIX}{key}"), "done");
    }
}

/// 完整導覽停在第幾章；沒開始或已看完為 None
fn full_progress() -> Option<usize> {
    storage().and_then(|s| s.get_item(FULL_KEY).ok().flatten()).and_then(|v| v.parse().ok())
}

fn save_full_progress(chapter: Option<usize>) {
    if let Some(s) = storage() {
        let _ = match chapter {
            Some(c) => s.set_item(FULL_KEY, &c.to_string()),
            None => s.remove_item(FULL_KEY),
        };
    }
}

/// 畫面上看得到的第一個符合元素
fn visible(selector: &str) -> Option<web_sys::Element> {
    let list = document().query_selector_all(selector).ok()?;
    (0..list.length())
        .filter_map(|i| list.item(i)?.dyn_into::<web_sys::Element>().ok())
        .find(|el| el.get_bounding_client_rect().width() > 0.0)
}

fn target_selector(target: &str) -> String {
    format!("[data-tour=\"{target}\"]")
}

#[derive(Clone, Copy, PartialEq)]
struct Run {
    /// 完整導覽：一章結束接下一章
    full: bool,
    chapter: usize,
    step: usize,
}

/// 教學狀態，放在登入後的外框
#[derive(Clone, Copy)]
pub struct Tour {
    run: RwSignal<Option<Run>>,
    catalog: RwSignal<bool>,
}

impl Tour {
    pub fn new() -> Self {
        Self { run: RwSignal::new(None), catalog: RwSignal::new(false) }
    }

    /// 打開教學目錄
    pub fn open_catalog(&self) {
        self.run.set(None);
        self.catalog.set(true);
    }

    fn start(&self, full: bool, chapter: usize) {
        self.catalog.set(false);
        if full {
            save_full_progress(Some(chapter));
        }
        self.run.set(Some(Run { full, chapter, step: 0 }));
    }

    fn next(&self) {
        let Some(run) = self.run.get_untracked() else { return };
        let all = chapters();
        if run.step + 1 < all[run.chapter].steps.len() {
            self.run.set(Some(Run { step: run.step + 1, ..run }));
            return;
        }
        mark_done(all[run.chapter].key);
        if run.full && run.chapter + 1 < all.len() {
            save_full_progress(Some(run.chapter + 1));
            self.run.set(Some(Run { chapter: run.chapter + 1, step: 0, ..run }));
        } else {
            if run.full {
                save_full_progress(None);
            }
            self.run.set(None);
        }
    }

    fn back(&self) {
        let Some(run) = self.run.get_untracked() else { return };
        if run.step > 0 {
            self.run.set(Some(Run { step: run.step - 1, ..run }));
        } else if run.full && run.chapter > 0 {
            let last = chapters()[run.chapter - 1].steps.len() - 1;
            self.run.set(Some(Run { chapter: run.chapter - 1, step: last, ..run }));
        }
    }

    /// 略過：單章記為看過；完整導覽記住停在哪一章，之後從目錄接著看
    fn skip(&self) {
        let Some(run) = self.run.get_untracked() else { return };
        let all = chapters();
        mark_done(all[run.chapter].key);
        if run.full {
            save_full_progress(Some(run.chapter));
        }
        self.run.set(None);
    }
}

/// 把元素放到指定位置；用 CSSOM 設定，不違反內容安全政策
fn place(el: &web_sys::HtmlElement, top: f64, left: f64, size: Option<(f64, f64)>) {
    let style = el.style();
    let _ = style.set_property("top", &format!("{top}px"));
    let _ = style.set_property("left", &format!("{left}px"));
    if let Some((w, h)) = size {
        let _ = style.set_property("width", &format!("{w}px"));
        let _ = style.set_property("height", &format!("{h}px"));
    }
}

/// 亮框、泡泡與教學目錄
#[component]
pub fn TourOverlay(tour: Tour) -> impl IntoView {
    let route = ctx().route;
    let spot = NodeRef::<leptos::html::Div>::new();
    let bubble = NodeRef::<leptos::html::Div>::new();
    let centered = RwSignal::new(true);
    // 每次換步驟加一，舊步驟的重試看到編號不同就停止
    let generation = StoredValue::new(0u64);
    // 教學結束當下已在畫面上的章節先不自動播，等它消失再出現才播，避免一章接一章跳出來
    let suppressed = StoredValue::new(Vec::<&'static str>::new());
    Effect::new(move |was_active: Option<bool>| {
        let active = tour.run.with(Option::is_some);
        if was_active == Some(true) && !active {
            let showing = chapters()
                .into_iter()
                .filter(|def| matches!(def.trigger, Trigger::Seen(selector) if visible(selector).is_some()))
                .map(|def| def.key)
                .collect();
            suppressed.set_value(showing);
        }
        active
    });

    // 自動開始：進到有教學的頁面、或教學的元素第一次出現
    let auto_start = move || {
        if tour.run.get_untracked().is_some() || tour.catalog.get_untracked() {
            return;
        }
        let path = route.get_untracked();
        let found = chapters().iter().position(|def| {
            !is_done(def.key)
                && match def.trigger {
                    Trigger::Route(r) => r == path,
                    Trigger::Seen(selector) => {
                        let shown = visible(selector).is_some();
                        let held = suppressed.with_value(|keys| keys.contains(&def.key));
                        if held && !shown {
                            suppressed.update_value(|keys| keys.retain(|k| *k != def.key));
                        }
                        shown && !held
                    }
                }
        });
        if let Some(chapter) = found {
            tour.start(false, chapter);
        }
    };
    Effect::new(move |_| {
        route.track();
        request_animation_frame(auto_start);
    });
    let watcher = set_interval_with_handle(auto_start, std::time::Duration::from_millis(1500)).ok();
    on_cleanup(move || {
        if let Some(handle) = watcher {
            handle.clear();
        }
    });

    // scroll 為真時把目標捲進畫面；只在剛換步驟時捲，之後跟著目標移動不搶使用者的捲動
    let locate = move |target: &'static str, scroll: bool| {
        let (Some(spot_el), Some(bubble_el)) = (spot.get_untracked(), bubble.get_untracked()) else { return };
        let view_w = window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1024.0);
        let view_h = window().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(768.0);
        let (bubble_w, bubble_h) = (bubble_el.offset_width() as f64, bubble_el.offset_height() as f64);
        match (!target.is_empty()).then(|| visible(&target_selector(target))).flatten() {
            Some(el) => {
                if scroll {
                    el.scroll_into_view_with_bool(false);
                }
                let rect = el.get_bounding_client_rect();
                let pad = 6.0;
                place(&spot_el, rect.top() - pad, rect.left() - pad, Some((rect.width() + pad * 2.0, rect.height() + pad * 2.0)));
                let below = rect.bottom() + 14.0;
                let top = if below + bubble_h < view_h { below } else { (rect.top() - bubble_h - 14.0).max(8.0) };
                let left = rect.left().clamp(8.0, (view_w - bubble_w - 8.0).max(8.0));
                place(&bubble_el, top, left, None);
                centered.set(false);
            }
            None => {
                place(&spot_el, view_h / 2.0, view_w / 2.0, Some((0.0, 0.0)));
                place(&bubble_el, ((view_h - bubble_h) / 2.0).max(8.0), ((view_w - bubble_w) / 2.0).max(8.0), None);
                centered.set(true);
            }
        }
    };

    // 每幀重試：先做這一步的動作，再等目標出現後定位；約 3 秒找不到就放在中央
    fn attempt(
        tries: u32,
        my_gen: u64,
        generation: StoredValue<u64>,
        act: &'static Act,
        acted: bool,
        target: &'static str,
        locate: impl Fn(&'static str, bool) + Copy + 'static,
    ) {
        request_animation_frame(move || {
            if generation.try_get_value() != Some(my_gen) {
                return;
            }
            let mut acted = acted;
            // 要指的東西已經在畫面上就不用再點，避免把展開的節點又收起來
            if !acted && !target.is_empty() && visible(&target_selector(target)).is_some() {
                acted = true;
            }
            if !acted {
                acted = match act {
                    Act::Click(selector) => match visible(selector) {
                        Some(el) => {
                            if let Ok(el) = el.dyn_into::<web_sys::HtmlElement>() {
                                el.click();
                            }
                            true
                        }
                        None => tries >= 180,
                    },
                    _ => true,
                };
            }
            let found = target.is_empty() || visible(&target_selector(target)).is_some();
            locate(target, true);
            if (!acted || !found) && tries < 180 {
                attempt(tries + 1, my_gen, generation, act, acted, target, locate);
            }
        });
    }

    Effect::new(move |_| {
        let Some(run) = tour.run.get() else { return };
        let def = chapters()[run.chapter];
        let step = &def.steps[run.step];
        if run.step == 0 && route.get_untracked() != def.page {
            navigate(def.page);
        }
        if let Act::Go(r) = step.act
            && route.get_untracked() != r
        {
            navigate(r);
        }
        generation.update_value(|g| *g += 1);
        attempt(0, generation.get_value(), generation, &step.act, false, step.target, locate);
    });

    // 頁面內容晚載入、視窗大小或捲動改變時，亮框與泡泡跟著目標移動
    let follow = move || {
        if let Some(run) = tour.run.get_untracked() {
            locate(chapters()[run.chapter].steps[run.step].target, false);
        }
    };
    let resize = window_event_listener(ev::resize, move |_| follow());
    on_cleanup(move || resize.remove());
    let tracker = set_interval_with_handle(follow, std::time::Duration::from_millis(300)).ok();
    on_cleanup(move || {
        if let Some(handle) = tracker {
            handle.clear();
        }
    });

    let keys = window_event_listener(ev::keydown, move |e: ev::KeyboardEvent| {
        if tour.run.get_untracked().is_none() {
            return;
        }
        let typing = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()).is_some_and(|el| {
            let tag = el.tag_name();
            tag == "INPUT" || tag == "TEXTAREA" || tag == "SELECT"
        });
        match e.key().as_str() {
            "Escape" => tour.skip(),
            "ArrowRight" if !typing => tour.next(),
            "ArrowLeft" if !typing => tour.back(),
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());

    let current = move || {
        tour.run.get().map(|run| {
            let all = chapters();
            let def = all[run.chapter];
            (run, def, &def.steps[run.step], all.len())
        })
    };

    view! {
        <Show when=move || tour.run.with(Option::is_some)>
            <div class="tour-spot" class:tour-dim=centered node_ref=spot></div>
            <div class="tour-bubble" role="dialog" aria-live="polite" node_ref=bubble>
                {move || {
                    current()
                        .map(|(run, def, step, total)| {
                            let count = if run.full {
                                tf("完整導覽 · 第 {0} / {1} 章 · 第 {2} / {3} 步", &[&(run.chapter + 1), &total, &(run.step + 1), &def.steps.len()])
                            } else {
                                tf("第 {0} / {1} 步", &[&(run.step + 1), &def.steps.len()])
                            };
                            let last = run.step + 1 == def.steps.len() && (!run.full || run.chapter + 1 == total);
                            // 第一次登入的歡迎頁提供完整導覽
                            let offer_full = !run.full && run.chapter == 0 && run.step == 0;
                            let can_back = run.step > 0 || (run.full && run.chapter > 0);
                            view! {
                                <p class="tour-count">{t(def.title)} " · " {count}</p>
                                <h3>{t(step.title)}</h3>
                                <p>{t(step.body)}</p>
                                <div class="tour-actions">
                                    <button class="btn ghost small" on:click=move |_| tour.skip()>
                                        {t("略過")}
                                    </button>
                                    <span class="spacer"></span>
                                    <Show when=move || can_back>
                                        <button class="btn small" on:click=move |_| tour.back()>
                                            {t("上一步")}
                                        </button>
                                    </Show>
                                    <Show when=move || offer_full>
                                        <button class="btn small" on:click=move |_| tour.start(true, 0)>
                                            {t("完整導覽")}
                                        </button>
                                    </Show>
                                    <button class="btn primary small" on:click=move |_| tour.next()>
                                        {if last { t("完成") } else { t("下一步") }}
                                    </button>
                                </div>
                            }
                        })
                }}
            </div>
        </Show>
        <Show when=move || tour.catalog.get()>
            <Modal title=t("新手教學") on_close=move |_| tour.catalog.set(false)>
                <TourCatalog tour=tour />
            </Modal>
        </Show>
    }
}

/// 教學目錄：完整導覽與各章
#[component]
fn TourCatalog(tour: Tour) -> impl IntoView {
    let all = chapters();
    let total = all.len();
    let resume = full_progress().filter(|chapter| *chapter < total);
    view! {
        <div class="tour-catalog">
            <p class="muted">{t("完整導覽會帶你依序走過全部功能，需要時自動切頁、開啟連線與物件；只做不改資料的動作。")}</p>
            <div class="actions left">
                {match resume {
                    Some(chapter) if chapter > 0 => {
                        view! {
                            <button class="btn primary" on:click=move |_| tour.start(true, chapter)>
                                {tf("繼續完整導覽（第 {0} / {1} 章）", &[&(chapter + 1), &total])}
                            </button>
                            <button class="btn" on:click=move |_| tour.start(true, 0)>
                                {t("從頭開始")}
                            </button>
                        }
                            .into_any()
                    }
                    _ => {
                        view! {
                            <button class="btn primary" on:click=move |_| tour.start(true, 0)>
                                {tf("開始完整導覽（{0} 章）", &[&total])}
                            </button>
                        }
                            .into_any()
                    }
                }}
            </div>
            <h3>{t("單獨看一章")}</h3>
            <ol class="tour-chapters">
                {all
                    .into_iter()
                    .enumerate()
                    .map(|(index, def)| {
                        view! {
                            <li>
                                <span>{t(def.title)}</span>
                                <span class="muted small">
                                    {if is_done(def.key) { t("✓ 看過") } else { t("未看") }}
                                </span>
                                <button class="btn small" on:click=move |_| tour.start(false, index)>
                                    {t("看這章")}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ol>
        </div>
    }
}
