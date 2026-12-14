# 測試用：裝了 pldebugger 的 PostgreSQL，只給除錯器驗收用
ARG PG=18
FROM postgres:${PG}
ARG PG
RUN apt-get update \
    && apt-get install -y --no-install-recommends postgresql-${PG}-pldebugger \
    && rm -rf /var/lib/apt/lists/*
CMD ["postgres", "-c", "shared_preload_libraries=plugin_debugger"]
