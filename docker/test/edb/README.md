# EDB 的模擬環境

## 重點

- 用一般 PostgreSQL 18 假裝成 EPAS 與 PGD，驗證 pgMote 的查詢寫法與畫面；不是真的 EDB，通過不代表在 EDB 上能用。
- 只能用在拋棄式容器：會改系統目錄與伺服器執行檔裡的版本字串。

## 步驟

① 啟動容器，允許修改系統目錄。

```bash
docker run -d --name pgmote-mock-edb -e POSTGRES_PASSWORD -p 127.0.0.1:55480:5432 postgres:18 -c allow_system_table_mods=on
```

② 把版本字串換成含 EnterpriseDB 的同長度文字，重啟容器。

```bash
docker exec -u root pgmote-mock-edb bash -c 'cd /usr/lib/postgresql/18/bin && perl -0pe "s/\(Debian ([^)]*)\)/my \$n=length(\$1)+7; \"(\".substr(\"EnterpriseDB mock\".(\" \" x 60),0,\$n).\")\"/ge" postgres > /tmp/pg.new && chmod 755 /tmp/pg.new && mv /tmp/pg.new postgres'
docker restart pgmote-mock-edb
```

③ 建一個資料庫，先跑 `mock-bdr.sql`，再跑 `mock-epas.sql`。

```bash
docker exec pgmote-mock-edb createdb -U postgres edb
cat docker/test/edb/mock-bdr.sql docker/test/edb/mock-epas.sql | docker exec -i pgmote-mock-edb psql -U postgres -d edb -v ON_ERROR_STOP=1
```

④ 模擬其他節點沒有回應：`UPDATE bdr.settings SET slow = true;`
