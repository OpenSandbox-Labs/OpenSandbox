FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends chromium chromium-driver && rm -rf /var/lib/apt/lists/*
WORKDIR /home/user
ENV HOME=/home/user
USER 1000:1000
ENTRYPOINT []
CMD ["/bin/true"]
