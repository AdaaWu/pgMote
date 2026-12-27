ARG PG_MAJOR=19

# 從官方映像檔取出用戶端工具、它們的函式庫與授權檔；C 函式庫用基底自己的
FROM postgres:${PG_MAJOR}-trixie AS tools
RUN set -eu; \
    bin="/usr/lib/postgresql/$PG_MAJOR/bin"; \
    mkdir -p "/out$bin" /out/usr/lib/ssl; \
    cp -P /usr/lib/ssl/cert.pem /usr/lib/ssl/certs /out/usr/lib/ssl/; \
    for tool in pg_dump pg_dumpall pg_restore psql; do \
        cp "$bin/$tool" "/out$bin/"; \
        ldd "$bin/$tool" | awk '$2 == "=>" { print $3 }' | grep -Ev '/lib(c|m|resolv)\.so' | while read -r lib; do \
            place="/out/usr${lib#/usr}"; \
            mkdir -p "${place%/*}"; \
            cp -L "$lib" "$place"; \
            echo "/usr${lib#/usr}" >> /files; \
        done; \
        echo "$bin/$tool" >> /files; \
    done; \
    sort -u /files | xargs realpath | xargs dpkg-query -S | cut -d: -f1 | sort -u | while read -r package; do \
        mkdir -p "/out/usr/share/doc/$package"; \
        cp -L "/usr/share/doc/$package/copyright" "/out/usr/share/doc/$package/"; \
    done

# 精簡映像檔：沒有 shell，以非 root 帳號執行
FROM gcr.io/distroless/cc-debian13:nonroot

ARG TARGETARCH
COPY --from=tools /out/ /
COPY --chmod=0755 bin/${TARGETARCH}/pgmote /usr/local/bin/pgmote
COPY bin/licenses/ /usr/share/doc/pgmote/
# 設定檔不含機密，放在系統目錄；加 chmod 會連帶改到新建的上層目錄，所以不加
COPY pgmote.toml /etc/pgmote/pgmote.toml

ENV PGMOTE_CONFIG=/etc/pgmote/pgmote.toml
ENV PGMOTE_DATA_DIR=/home/nonroot/pgmote
USER 65532:65532
EXPOSE 8432
# 家目錄在基底映像檔已屬於非 root 帳號，掛載後資料目錄由 pgMote 自行建立
VOLUME ["/home/nonroot"]
ENTRYPOINT ["/usr/local/bin/pgmote"]
