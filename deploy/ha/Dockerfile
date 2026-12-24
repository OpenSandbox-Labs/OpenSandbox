FROM debian:bookworm-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    postgresql-15 patroni python3-etcd etcd-server haproxy curl && rm -rf /var/lib/apt/lists/* \
    && mkdir /cluster && chown postgres:postgres /cluster
USER postgres
