# Build context contains the four static musl executables only.
FROM scratch
ARG REVISION
LABEL org.opencontainers.image.title="Nyoru headless" \
      org.opencontainers.image.revision="$REVISION"
COPY nyoru nyoru-worker nyorud nyoru-relay /bin/
ENV PATH=/bin NYORU_HOME=/var/lib/nyoru
USER 10001:10001
CMD ["/bin/nyorud"]
