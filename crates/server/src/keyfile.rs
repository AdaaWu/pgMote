//! 資料金鑰檔：外部登入時資料金鑰的來源

use std::{
    fs,
    io::{BufRead, Write},
    path::Path,
};

use zeroize::Zeroizing;

use crate::{
    accounts, audit, auth,
    config::{self, Config},
    crypto::{self, Key},
    storage::{Store, tighten, write_private},
};

const NAME: &str = "dek.key";

pub fn exists(data_dir: &Path) -> bool {
    data_dir.join(NAME).exists()
}

fn read(data_dir: &Path) -> Result<Key, String> {
    let path = data_dir.join(NAME);
    tighten(&path, 0o600)?;
    let text = fs::read_to_string(&path).map_err(|e| format!("讀不到金鑰檔 {}：{e}", path.display()))?;
    let text = Zeroizing::new(text);
    let raw = crypto::b64url_decode(text.trim()).map(Zeroizing::new);
    let key = raw.and_then(|raw| <[u8; 32]>::try_from(&raw[..]).ok());
    key.map(Zeroizing::new).ok_or(format!("金鑰檔 {} 的內容不正確，請重新執行 pgmote export-key", path.display()))
}

/// 先寫暫存檔再改名，中途失敗不會弄壞原本的
fn write(data_dir: &Path, key: &Key) -> Result<(), String> {
    let path = data_dir.join(NAME);
    let partial = data_dir.join(format!("{NAME}.new"));
    let text = Zeroizing::new(crypto::b64url(&key[..]) + "\n");
    write_private(&partial, text.as_bytes())?;
    fs::rename(&partial, &path).map_err(|e| format!("無法寫入 {}：{e}", path.display()))
}

/// 啟動時取得資料金鑰；還沒有任何人解得開時產生一把
pub fn load(config: &Config, store: &Store) -> Result<Option<Key>, String> {
    let dir = &config.data_dir;
    if !config.key_file {
        if exists(dir) {
            eprintln!("警告：{} 還在，拿到它就能解開已存的密碼；不再需要外部登入時請刪除", dir.join(NAME).display());
        }
        return Ok(None);
    }
    if exists(dir) {
        return read(dir).map(Some);
    }
    let fresh = store
        .call_blocking(|conn| {
            let tx = conn.transaction()?;
            if accounts::vault_exists(&tx)? {
                return Ok(false);
            }
            accounts::clear_secrets(&tx)?;
            tx.commit()?;
            Ok(true)
        })
        .map_err(|e| format!("讀不到本地儲存：{e}"))?;
    if !fresh {
        return Err("security.key_source 是 file，但還沒有金鑰檔。請先執行 pgmote export-key".into());
    }
    let key = Zeroizing::new(crypto::random_bytes::<32>());
    write(dir, &key)?;
    println!("已產生金鑰檔 {}，請和資料一起備份並限制誰能讀取", dir.join(NAME).display());
    Ok(Some(key))
}

fn ask(prompt: &str) -> Result<Zeroizing<String>, String> {
    print!("{prompt}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = Zeroizing::new(String::new());
    std::io::stdin().lock().read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_owned()))
}

/// 讀密碼時關掉終端機的回顯
#[cfg(unix)]
fn ask_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    // SAFETY: termios 是純資料；只在 tcgetattr 成功時才使用它填的內容
    unsafe {
        let mut old = std::mem::zeroed::<libc::termios>();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut old) != 0 {
            return ask(prompt);
        }
        let mut hidden = old;
        hidden.c_lflag &= !libc::ECHO;
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &hidden);
        let answer = ask(prompt);
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &old);
        println!();
        answer
    }
}

#[cfg(not(unix))]
fn ask_password(prompt: &str) -> Result<Zeroizing<String>, String> {
    println!("輸入的密碼會顯示在畫面上，請確認旁邊沒有人。");
    ask(prompt)
}

/// 用本地帳號的密碼解開資料金鑰，寫成金鑰檔
pub fn export(config: &Config) -> Result<(), String> {
    config::refuse_root()?;
    let store = Store::open(&config.data_dir)?;
    println!("這個動作會把解開已存密碼用的金鑰寫進資料目錄。之後拿到資料目錄的人就能解開那些密碼。");
    let name = ask("本地帳號（直接按 Enter 用 admin）：")?;
    let name = if name.trim().is_empty() { accounts::ADMIN.to_owned() } else { name.trim().to_owned() };
    let password = ask_password("密碼：")?;

    let account = store.call_blocking(|conn| accounts::by_name(conn, &name)).map_err(|e| format!("讀不到帳號：{e}"))?;
    let account = account.filter(|account| {
        let hash = account.password_hash.as_deref();
        !account.disabled && hash.is_some_and(|hash| crypto::verify_password(password.as_bytes(), hash))
    });
    let account = account.ok_or("帳號或密碼不正確，沒有寫出金鑰")?;
    let (Some(salt), Some(wrapped)) = (&account.kdf_salt, &account.wrapped_dek) else {
        return Err("這個帳號重設後還沒有拿到資料金鑰，請改用其他本地帳號".into());
    };
    let key = auth::unwrap_dek(&crypto::derive_kek(password.as_bytes(), salt)?, wrapped)?;
    write(&config.data_dir, &key)?;
    store
        .call_blocking(|conn| {
            audit::insert(conn, "auth.key_exported", true, "local", Some(&account.user.username), None, None)
        })
        .map_err(|e| format!("金鑰已寫出，但稽核紀錄寫入失敗：{e}"))?;

    println!("已寫出 {}。", config.data_dir.join(NAME).display());
    if !config.key_file {
        println!("接著在設定檔加上：\n\n    [security]\n    key_source = \"file\"\n");
    }
    Ok(())
}
