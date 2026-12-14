# 測試用容器

只給本機驗收用，不是正式部署。

## pldebugger（預存程序除錯器）

PostgreSQL 18 用埠 55442、14 用埠 55443，啟動時已預載 `plugin_debugger`。

```sh
docker build -t pgmote-pldbg:18 --build-arg PG=18 docker/test/pldebugger
docker build -t pgmote-pldbg:14 --build-arg PG=14 docker/test/pldebugger
docker run -d --name pgmote-pldbg18 -e POSTGRES_PASSWORD=<自訂> -p 127.0.0.1:55442:5432 pgmote-pldbg:18
docker run -d --name pgmote-pldbg14 -e POSTGRES_PASSWORD=<自訂> -p 127.0.0.1:55443:5432 pgmote-pldbg:14
```

建好後在資料庫執行 `CREATE EXTENSION pldbgapi;`。
