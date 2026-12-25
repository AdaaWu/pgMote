//! 偏好設定：主題立即套用、語系重新載入後套用，並寫回伺服器

use crate::i18n::t;
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, Preferences};

use crate::{api, editor, i18n};

const THEME_KEY: &str = "pgmote.theme";

/// 登入後共用的偏好設定狀態
#[derive(Clone, Copy)]
pub struct Prefs {
    pub current: RwSignal<Preferences>,
    pub dialog: RwSignal<bool>,
}

/// 把主題套到頁面；system 交給樣式表跟隨系統設定
pub fn apply_theme(theme: &str) {
    if let Some(root) = document().document_element() {
        let _ = match theme {
            "light" | "dark" => root.set_attribute("data-theme", theme),
            _ => root.remove_attribute("data-theme"),
        };
    }
    // 記在瀏覽器，下次載入時在取得設定前就先套用
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(THEME_KEY, theme);
    }
    editor::refresh_theme();
}

/// 記在瀏覽器的版面設定
fn load_text(key: &str) -> Option<String> {
    window().local_storage().ok().flatten()?.get_item(key).ok().flatten()
}

fn save_text(key: &str, value: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(key, value);
    }
}

pub fn load_flag(key: &str) -> Option<bool> {
    load_text(key).map(|text| text == "1")
}

pub fn save_flag(key: &str, value: bool) {
    save_text(key, if value { "1" } else { "0" });
}

pub fn load_number(key: &str) -> Option<f64> {
    load_text(key)?.parse().ok()
}

pub fn save_number(key: &str, value: f64) {
    save_text(key, &value.to_string());
}

/// 頁面載入時套用上次的主題
pub fn apply_saved_theme() {
    let saved = window().local_storage().ok().flatten().and_then(|storage| storage.get_item(THEME_KEY).ok().flatten());
    if let Some(theme) = saved {
        apply_theme(&theme);
    }
}

/// 記住語系；和目前畫面不同就重新載入頁面
fn apply_language(language: &str) {
    if i18n::saved() == language {
        return;
    }
    i18n::remember(language);
    if i18n::resolve(language) != i18n::current() {
        let _ = window().location().reload();
    }
}

impl Prefs {
    pub fn new() -> Self {
        let prefs = Self {
            current: RwSignal::new(Preferences { theme: "system".into(), row_limit: 1000, language: i18n::saved() }),
            dialog: RwSignal::new(false),
        };
        spawn_local(async move {
            if let Ok(saved) = api::get::<Preferences>("/api/preferences").await {
                apply_theme(&saved.theme);
                apply_language(&saved.language);
                prefs.current.set(saved);
            }
        });
        prefs
    }

    /// 寫回伺服器；成功後才更新本地狀態
    pub async fn save(self, next: Preferences) -> Result<(), ApiError> {
        let saved = api::put::<_, Preferences>("/api/preferences", &next).await?;
        apply_theme(&saved.theme);
        apply_language(&saved.language);
        self.current.set(saved);
        Ok(())
    }

    /// 切換主題：立即套用，再寫回伺服器
    pub fn set_theme(self, theme: &'static str) {
        apply_theme(theme);
        let next = Preferences { theme: theme.into(), ..self.current.get_untracked() };
        spawn_local(async move {
            let _ = self.save(next).await;
        });
    }
}

pub const THEMES: [(&str, &str); 3] = [("system", "跟隨系統"), ("light", "淺色"), ("dark", "深色")];

/// 偏好設定對話框
#[component]
pub fn PrefsDialog() -> impl IntoView {
    let prefs = expect_context::<Prefs>();
    let row_limit = RwSignal::new(prefs.current.get_untracked().row_limit.to_string());
    let language = RwSignal::new(prefs.current.get_untracked().language);
    let error = RwSignal::new(None::<ApiError>);
    let saved = RwSignal::new(false);

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        error.set(None);
        saved.set(false);
        let limit = row_limit.get_untracked().trim().parse::<i64>().unwrap_or(-1);
        let next = Preferences { row_limit: limit, language: language.get_untracked(), ..prefs.current.get_untracked() };
        spawn_local(async move {
            match prefs.save(next).await {
                Ok(()) => saved.set(true),
                Err(e) => error.set(Some(e)),
            }
        });
    };

    view! {
        <crate::ui::Modal title=t("偏好設定") guide=&crate::guide::PREFS on_close=move |_| prefs.dialog.set(false)>
            <form on:submit=submit>
                <fieldset class="theme-pick">
                    <legend>{t("主題")}</legend>
                    {THEMES
                        .iter()
                        .map(|(value, label)| {
                            view! {
                                <label class="inline">
                                    <input
                                        type="radio"
                                        name="theme"
                                        prop:checked=move || prefs.current.with(|p| p.theme == *value)
                                        on:change=move |_| prefs.set_theme(value)
                                    />
                                    {t(label)}
                                </label>
                            }
                        })
                        .collect_view()}
                </fieldset>
                <label>
                    {t("語系")}
                    <select bind:value=language>
                        <option value="system">{t("跟隨瀏覽器")}</option>
                        {i18n::languages().into_iter().map(|l| view! { <option value=l.code>{l.name}</option> }).collect_view()}
                    </select>
                    <small>{t("換語系會重新載入頁面，SQL 分頁裡還沒存檔的文字會清掉。")}</small>
                </label>
                <label>
                    {t("查詢結果列數上限")}
                    <input type="number" min="100" max="100000" step="1" required bind:value=row_limit />
                    <small>{t("100 到 100000；超過的列會捨棄並提示結果不完整，下一次執行生效。")}</small>
                </label>
                <crate::ui::ErrorBox error=error />
                <Show when=move || saved.get()>
                    <p class="notice ok">{t("✓ 已儲存")}</p>
                </Show>
                <div class="actions">
                    <button class="btn primary" type="submit">
                        {t("儲存")}
                    </button>
                </div>
            </form>
        </crate::ui::Modal>
    }
}
