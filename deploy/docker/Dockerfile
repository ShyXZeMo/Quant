# Build context is the portable Linux release. No registry access or toolchain in this step.
FROM scratch
WORKDIR /app
COPY quantxzemo /app/quantxzemo
COPY web/ /app/web/
COPY examples/ /app/examples/
COPY config/ /app/config/
COPY --chown=10001:10001 empty/ /data/
COPY --chown=10001:10001 empty/ /backups/
USER 10001:10001
ENV QUANTXZEMO_DATA=/data
EXPOSE 8787
ENTRYPOINT ["/app/quantxzemo"]
CMD ["web","--no-open","--listen","0.0.0.0:8787"]
