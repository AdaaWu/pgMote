use pgmote_server::{Config, app};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = Config::default();
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    println!("pgMote 已啟動：http://{}", listener.local_addr()?);

    axum::serve(listener, app()).await
}
