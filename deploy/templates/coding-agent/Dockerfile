FROM node:22-bookworm
RUN npm install -g @openai/codex && npm cache clean --force
WORKDIR /home/user
ENV HOME=/home/user
USER 1000:1000
ENTRYPOINT []
CMD ["/bin/true"]
