# 精簡映像檔：只放發行檔，以非 root 帳號執行
FROM gcr.io/distroless/cc-debian12:nonroot

ARG TARGETARCH
COPY --chmod=0755 bin/${TARGETARCH}/pgmote /usr/local/bin/pgmote
COPY --chown=65532:65532 --chmod=0600 pgmote.toml /home/nonroot/pgmote/pgmote.toml

ENV PGMOTE_DATA_DIR=/home/nonroot/pgmote
USER 65532:65532
EXPOSE 8432
VOLUME ["/home/nonroot/pgmote"]
ENTRYPOINT ["/usr/local/bin/pgmote"]
