# 精簡映像檔：只放發行檔，以非 root 帳號執行
FROM gcr.io/distroless/cc-debian12:nonroot

ARG TARGETARCH
COPY --chmod=0755 bin/${TARGETARCH}/pgmote /usr/local/bin/pgmote
# 設定檔不含機密，放在系統目錄；加 chmod 會連帶改到新建的上層目錄，所以不加
COPY pgmote.toml /etc/pgmote/pgmote.toml

ENV PGMOTE_CONFIG=/etc/pgmote/pgmote.toml
ENV PGMOTE_DATA_DIR=/home/nonroot/pgmote
USER 65532:65532
EXPOSE 8432
# 家目錄在基底映像檔已屬於非 root 帳號，掛載後資料目錄由 pgMote 自行建立
VOLUME ["/home/nonroot"]
ENTRYPOINT ["/usr/local/bin/pgmote"]
