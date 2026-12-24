# Dual API replicas and PostgreSQL failover

[Home](../README.md) · [Documentation](README.md) · [简体中文](ha.zh-CN.md)

This independent Compose stack runs only the control plane, uses separate state and publishes no host ports. Three PostgreSQL 15 instances have separate volumes. Patroni elects a primary using three etcd members. Strict synchronous replication requires at least one synchronous standby to acknowledge commits. HAProxy routes database traffic only to the member returning 200 on Patroni's `/primary` and disconnects clients when it loses primary status. Both API replicas share read-only keys and a database endpoint. HAProxy checks control-plane health via `/controlz`.

## Deploy

Run from the repository root on Linux with Docker Compose v2. Choose a dedicated project name and preserve these variables for subsequent operations.

```sh
docker build -t opensandbox:ha-local .
export OPENSANDBOX_IMAGE=opensandbox:ha-local
export COMPOSE_PROJECT_NAME=osha-lab
export HA_TOOL_IMAGE=osha-lab:patroni
bash deploy/ha/up.sh
docker compose -f deploy/ha/compose.yaml exec -T proxy curl -fs localhost:8080/controlz
docker compose -f deploy/ha/compose.yaml exec -T pg1 patronictl -c /tmp/patroni.yml list
```

On first use the script builds dependencies, initializes a dedicated key volume and waits for both standbys to replay logs. A temporary migration container creates tables as the application role and exits. Both APIs run statelessly. Internal endpoints are `proxy:8080` and `proxy:55433` for API and database traffic. The example reserves the `node-local → worker` route. Without an execution worker, expect `workers=0` and an unavailable `/readyz`. Stop with `docker compose -f deploy/ha/compose.yaml down` to retain data and key volumes.

## Isolated failover exercise

```sh
OPENSANDBOX_IMAGE=opensandbox:ha-local bash tests/ha.sh
```

The script creates a random project and removes its volumes on exit. It compares API identities, commits a test row through the database proxy, stops API 1 and requires four consecutive responses from API 2 through the shared endpoint. It then sends SIGKILL to the primary container and checks that one other member becomes the sole primary, API 2 reconnects, the row remains readable and a new transaction commits. Only reads are retried. Requests can time out during failover. Reconcile writes by request ID.

## Limitations

Container failures on one Docker host do not simulate site or host loss or network partitions. HAProxy, Redis and the host are single points of failure. Restrict etcd and Patroni administration to a trusted isolated network. Before spanning hosts, configure mutual TLS, access controls, separate failure domains, redundant load balancing and highly available Redis. Back up the database, WAL and keys separately. Writes wait if all synchronous standbys disconnect. Disabling synchronous replication invalidates lossless recovery claims. Test worker takeover separately with `tests/worker-takeover.sh`.

## Exercise on 2026-12-24

An isolated Docker network on occ-node used the existing `opensandbox:osfinal` image. A fixed three-second removal delay initially failed with connection timeouts. After switching to bounded polling and recreating the environment, four checks passed within five seconds of stopping API 1. After pg1 was killed, pg3 promoted automatically. API health, historical reads and a new commit passed within 22 seconds. This single observation does not cover a fresh build or sustained load.
