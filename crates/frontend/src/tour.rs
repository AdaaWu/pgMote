//! 新手教學：逐步亮起畫面上的元素，旁邊用泡泡說明，可上一步、下一步、略過

use leptos::{ev, prelude::*};
use wasm_bindgen::JsCast;

use crate::ctx::{ctx, navigate};

/// 教學的一步；target 是元素的 data-tour 值，空字串表示畫面中央的說明
pub struct Step {
    pub target: &'static str,
    pub title: &'static str,
    pub body: &'static str,
}

/// 一套教學：所屬頁面與步驟
pub struct TourDef {
    pub key: &'static str,
    pub route: &'static str,
    pub steps: &'static [Step],
}

pub const MAIN: TourDef = TourDef {
    key: "main",
    route: "/",
    steps: &[
        Step { target: "", title: "歡迎使用 pgMote", body: "跟著幾個步驟認識怎麼開始。隨時可以按「略過」，之後按頂列的「新手教學」再看一次。" },
        Step { target: "sidebar-add", title: "第一步：新增連線", body: "按「新增」填主機、埠、帳號與密碼，存起來下次直接用。只想用一次就按旁邊的「臨時」。" },
        Step { target: "sidebar-conns", title: "開啟連線", body: "點一下連線名稱就會連上資料庫，下面會出現資料庫、schema、資料表的物件樹。" },
        Step { target: "topbar-nav", title: "切換功能頁", body: "頂列是各功能頁：稽核紀錄、背景程序、備份還原、伺服器、ERD、結構比對、終端機。每頁第一次打開都有自己的教學。" },
        Step { target: "topbar-prefs", title: "偏好設定", body: "切換淺色或深色主題，設定查詢結果最多顯示幾列。" },
        Step { target: "topbar-tour", title: "隨時重看教學", body: "忘了怎麼用就按這裡，會重播目前這頁的教學。每頁標題下也有「說明手冊」可以展開。" },
    ],
};

pub const TERMINAL: TourDef = TourDef {
    key: "terminal",
    route: "/terminal",
    steps: &[
        Step { target: "terminal-open", title: "開一個 psql", body: "選連線與資料庫後按「開啟」，就會在下面出現一個真正的 psql。" },
        Step { target: "terminal-guide", title: "不知道打什麼？", body: "展開說明手冊，點常用指令（例如 \\dt 列出資料表）就會填進輸入框，按 Enter 執行。" },
        Step { target: "", title: "安全限制", body: "會寫檔、執行主機指令、切換連線的指令會被擋下，畫面會顯示原因。Ctrl+C 可以中斷跑太久的查詢。" },
    ],
};

pub const AUDIT: TourDef = TourDef {
    key: "audit",
    route: "/audit",
    steps: &[
        Step { target: "audit-filter", title: "挑事件種類", body: "用這個下拉選單只看一種事件，例如「登入」或「建立備份」；選「全部事件」會列出全部。" },
        Step { target: "audit-list", title: "稽核清單", body: "每一列是一次操作，記錄時間、事件、成功或失敗、來源位址與連線。最新的在最上面。" },
        Step { target: "", title: "看更舊的紀錄", body: "清單超過一頁時，下方會出現「載入更舊的紀錄」。紀錄只能新增，不會記密碼、SQL 全文與查詢結果。" },
    ],
};

pub const JOBS: TourDef = TourDef {
    key: "jobs",
    route: "/jobs",
    steps: &[
        Step { target: "jobs-intro", title: "背景程序是什麼", body: "維護、匯入匯出、備份還原都在背景跑，開始後會列在這裡。登出後清單會清空。" },
        Step { target: "jobs-list", title: "程序清單", body: "每列顯示種類、內容、連線與狀態。點一列，下方會顯示伺服器輸出。" },
        Step { target: "", title: "終止與清除", body: "執行中的程序有「終止」按鈕；結束的程序改成「清除」，按了就從清單移除。清單每 2 秒自動更新。" },
    ],
};

pub const BACKUPS: TourDef = TourDef {
    key: "backups",
    route: "/backups",
    steps: &[
        Step { target: "backups-form", title: "選要備份什麼", body: "先選「連線」與「範圍」，再選資料庫、格式與內容。需要先在工作區開啟連線，下拉選單才有選項。" },
        Step { target: "backups-start", title: "開始備份", body: "按「開始備份」會在背景產生備份檔，進度可到「背景程序」頁看。" },
        Step { target: "backups-upload", title: "上傳現成備份", body: "手上已有備份檔時，選檔後按「上傳備份檔」，就能出現在下方清單。" },
        Step { target: "backups-files", title: "備份檔清單", body: "每個備份檔可按「下載」、「還原…」或「刪除」。還原前會讓你選目標資料庫。" },
        Step { target: "", title: "還原前先小心", body: "勾「先刪除同名物件（危險）」會覆蓋目標資料庫的同名物件，確認目標資料庫選對再按「開始還原」。" },
    ],
};

pub const SERVER: TourDef = TourDef {
    key: "server",
    route: "/server",
    steps: &[
        Step { target: "server-link", title: "選連線", body: "先選要管理的連線，下面的內容都屬於這條連線的伺服器。沒有連線時先回工作區開啟一個。" },
        Step { target: "server-tabs", title: "四個分頁", body: "「監控」看即時狀態，「參數」查與改伺服器設定，「操作」做伺服器層動作，「遠端設定檔」編輯主機上的設定檔。" },
        Step { target: "", title: "改參數的流程", body: "在「參數」分頁點一列參數，按「加入變更」，再「預覽語句」確認內容，最後「確認並套用」。標示「需重啟」的參數要重啟伺服器才生效。" },
    ],
};

pub const ERD: TourDef = TourDef {
    key: "erd",
    route: "/erd",
    steps: &[
        Step { target: "erd-pick", title: "選要畫哪個 schema", body: "依序選「連線」、「資料庫」、「Schema」，下面就會畫出這個 schema 的資料表與關聯。" },
        Step { target: "erd-reload", title: "重新讀取", body: "資料庫結構改過之後按「重新讀取」，圖會更新。表頭可以拖曳；圖亂了就按「重新排列」。" },
        Step { target: "erd-export", title: "匯出圖檔", body: "按「匯出 SVG」把目前的圖存成檔案，可放進文件或簡報。" },
        Step { target: "erd-design", title: "設計新表", body: "在這裡用文字寫表與欄位，按「預覽語句」先看會執行什麼，確認後再按「建立」。" },
    ],
};

pub const COMPARE: TourDef = TourDef {
    key: "compare",
    route: "/compare",
    steps: &[
        Step { target: "compare-sides", title: "選來源與目標", body: "左邊「來源」、右邊「目標」各選連線、資料庫與 schema。比對結果會告訴你目標要怎麼改才會跟來源一樣。" },
        Step { target: "compare-drops", title: "要不要包含刪除", body: "勾「包含刪除語句」，產生的語句會連目標多出來的物件一起刪掉。不確定就先不勾。" },
        Step { target: "compare-run", title: "開始比對", body: "按「比對」後，上方會顯示只有來源有、只有目標有、不同、相同的數量。" },
        Step { target: "", title: "看結果與語句", body: "比對完成後，可用「清單」或「圖」兩種方式看差異，下方的「同步腳本」可「複製」、「下載」或「在 SQL 分頁開啟」。腳本不會自動執行，請檢查後再跑。" },
    ],
};

/// 頁面對應的教學；沒有就是 None
fn tour_for(route: &str) -> Option<&'static TourDef> {
    [&MAIN, &TERMINAL, &AUDIT, &JOBS, &BACKUPS, &SERVER, &ERD, &COMPARE].into_iter().find(|t| t.route == route)
}

const DONE_PREFIX: &str = "pgmote.tour.";

fn is_done(key: &str) -> bool {
    window().local_storage().ok().flatten().and_then(|s| s.get_item(&format!("{DONE_PREFIX}{key}")).ok().flatten()).is_some()
}

fn mark_done(key: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(&format!("{DONE_PREFIX}{key}"), "done");
    }
}

/// 目前進行中的教學與步驟
#[derive(Clone, Copy)]
pub struct Tour {
    active: RwSignal<Option<(&'static TourDef, usize)>>,
}

impl Tour {
    pub fn new() -> Self {
        Self { active: RwSignal::new(None) }
    }

    /// 重播目前頁面的教學
    pub fn replay(&self) {
        let route = ctx().route.get_untracked();
        if let Some(def) = tour_for(&route).or(Some(&MAIN)) {
            if def.route != route {
                navigate(def.route);
            }
            self.active.set(Some((def, 0)));
        }
    }

    fn finish(&self) {
        if let Some((def, _)) = self.active.get_untracked() {
            mark_done(def.key);
        }
        self.active.set(None);
    }
}

/// 把元素放到 (top, left, width, height)；用 CSSOM 設定，不違反內容安全政策
fn place(el: &web_sys::HtmlElement, top: f64, left: f64, width: Option<f64>, height: Option<f64>) {
    let style = el.style();
    let _ = style.set_property("top", &format!("{top}px"));
    let _ = style.set_property("left", &format!("{left}px"));
    if let Some(w) = width {
        let _ = style.set_property("width", &format!("{w}px"));
    }
    if let Some(h) = height {
        let _ = style.set_property("height", &format!("{h}px"));
    }
}

/// 亮框與泡泡；放在登入後的外框裡，第一次進到有教學的頁面會自動開始
#[component]
pub fn TourOverlay(tour: Tour) -> impl IntoView {
    let route = ctx().route;
    let spot = NodeRef::<leptos::html::Div>::new();
    let bubble = NodeRef::<leptos::html::Div>::new();
    // 找不到目標元素時改在畫面中央顯示
    let centered = RwSignal::new(true);
    let tick = RwSignal::new(0u32);

    // 進到有教學、還沒看過的頁面就自動開始
    Effect::new(move |_| {
        let path = route.get();
        if tour.active.get_untracked().is_some() {
            return;
        }
        if let Some(def) = tour_for(&path)
            && !is_done(def.key)
        {
            tour.active.set(Some((def, 0)));
        }
    });

    // 換步驟或視窗大小改變時重新定位；目標可能還沒畫出來，最多重試約 1 秒
    let locate = move || {
        let Some((def, index)) = tour.active.get_untracked() else { return };
        let step = &def.steps[index];
        let (Some(spot_el), Some(bubble_el)) = (spot.get_untracked(), bubble.get_untracked()) else { return };
        let target = (!step.target.is_empty())
            .then(|| document().query_selector(&format!("[data-tour=\"{}\"]", step.target)).ok().flatten())
            .flatten()
            .filter(|el| el.get_bounding_client_rect().width() > 0.0);
        let view_w = window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1024.0);
        let view_h = window().inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(768.0);
        let bubble_w = bubble_el.offset_width() as f64;
        let bubble_h = bubble_el.offset_height() as f64;
        match target {
            Some(el) => {
                el.scroll_into_view_with_bool(false);
                let rect = el.get_bounding_client_rect();
                let pad = 6.0;
                place(&spot_el, rect.top() - pad, rect.left() - pad, Some(rect.width() + pad * 2.0), Some(rect.height() + pad * 2.0));
                let below = rect.bottom() + 14.0;
                let top = if below + bubble_h < view_h { below } else { (rect.top() - bubble_h - 14.0).max(8.0) };
                let left = rect.left().clamp(8.0, (view_w - bubble_w - 8.0).max(8.0));
                place(&bubble_el, top, left, None, None);
                centered.set(false);
            }
            None => {
                place(&spot_el, view_h / 2.0, view_w / 2.0, Some(0.0), Some(0.0));
                place(&bubble_el, ((view_h - bubble_h) / 2.0).max(8.0), ((view_w - bubble_w) / 2.0).max(8.0), None, None);
                centered.set(true);
            }
        }
    };

    Effect::new(move |_| {
        let Some((def, index)) = tour.active.get() else { return };
        if route.get_untracked() != def.route {
            navigate(def.route);
        }
        let _ = index;
        tick.set(0);
        // 等畫面更新後再量位置，目標還沒出現就再等幾幀
        fn retry(locate: impl Fn() + Clone + 'static, tick: RwSignal<u32>, target: &'static str) {
            request_animation_frame(move || {
                locate();
                let found = target.is_empty()
                    || document().query_selector(&format!("[data-tour=\"{target}\"]")).ok().flatten().is_some();
                let n = tick.get_untracked();
                if !found && n < 60 {
                    tick.set(n + 1);
                    retry(locate, tick, target);
                }
            });
        }
        retry(locate, tick, def.steps[index].target);
    });

    let resize = window_event_listener(ev::resize, move |_| locate());
    on_cleanup(move || resize.remove());

    let keys = window_event_listener(ev::keydown, move |e: ev::KeyboardEvent| {
        let Some((def, index)) = tour.active.get_untracked() else { return };
        // 輸入框裡打字時不攔截
        let typing = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()).is_some_and(|el| {
            let tag = el.tag_name();
            tag == "INPUT" || tag == "TEXTAREA" || tag == "SELECT"
        });
        match e.key().as_str() {
            "Escape" => tour.finish(),
            "ArrowRight" if !typing => {
                if index + 1 < def.steps.len() {
                    tour.active.set(Some((def, index + 1)));
                } else {
                    tour.finish();
                }
            }
            "ArrowLeft" if !typing && index > 0 => tour.active.set(Some((def, index - 1))),
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());

    let step = move || tour.active.get().map(|(def, index)| (&def.steps[index], index, def.steps.len()));

    view! {
        <Show when=move || tour.active.with(Option::is_some)>
            <div class="tour-spot" class:tour-dim=centered node_ref=spot></div>
            <div class="tour-bubble" role="dialog" aria-live="polite" node_ref=bubble>
                {move || {
                    step()
                        .map(|(s, index, total)| {
                            view! {
                                <p class="tour-count">{format!("第 {} / {} 步", index + 1, total)}</p>
                                <h3>{s.title}</h3>
                                <p>{s.body}</p>
                                <div class="tour-actions">
                                    <button class="btn ghost small" on:click=move |_| tour.finish()>
                                        "略過"
                                    </button>
                                    <span class="spacer"></span>
                                    <Show when=move || { index > 0 }>
                                        <button
                                            class="btn small"
                                            on:click=move |_| {
                                                if let Some((def, i)) = tour.active.get_untracked() {
                                                    tour.active.set(Some((def, i.saturating_sub(1))));
                                                }
                                            }
                                        >
                                            "上一步"
                                        </button>
                                    </Show>
                                    <button
                                        class="btn primary small"
                                        on:click=move |_| {
                                            if let Some((def, i)) = tour.active.get_untracked() {
                                                if i + 1 < def.steps.len() {
                                                    tour.active.set(Some((def, i + 1)));
                                                } else {
                                                    tour.finish();
                                                }
                                            }
                                        }
                                    >
                                        {if index + 1 < total { "下一步" } else { "完成" }}
                                    </button>
                                </div>
                            }
                        })
                }}
            </div>
        </Show>
    }
}
