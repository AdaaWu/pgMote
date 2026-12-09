use gloo_net::http::Request;
use leptos::prelude::*;
use pgmote_shared::HealthResponse;

async fn fetch_health() -> Result<HealthResponse, String> {
    let response = Request::get("/api/health").send().await.map_err(|e| e.to_string())?;
    response.json().await.map_err(|e| e.to_string())
}

#[component]
fn App() -> impl IntoView {
    let health = LocalResource::new(fetch_health);

    view! {
        <main>
            <h1>"pgMote"</h1>
            <Suspense fallback=|| view! { <p>"連線中…"</p> }>
                {move || health.get().map(|result| match result {
                    Ok(h) => view! { <p>{format!("伺服器狀態：{}，版本 {}", h.status, h.version)}</p> }.into_any(),
                    Err(e) => view! { <p>{format!("無法連到伺服器：{e}")}</p> }.into_any(),
                })}
            </Suspense>
        </main>
    }
}

fn main() {
    mount_to_body(App);
}
