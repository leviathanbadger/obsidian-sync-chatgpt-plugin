FROM node:22-bookworm-slim@sha256:bb1bfa8eeb0ecbb463fc52f1b689d147b73f53cc57ab6cf0d22eb27504e27070
RUN npm install -g --no-audit --no-fund obsidian-headless@0.0.14 \
    && npm cache clean --force \
    && mkdir -p /state /replica /author /export/.obsidian /status \
    && chown -R node:node /state /replica /author /export /status
ENV HOME=/state
COPY proof.mjs bootstrap.mjs worker.mjs export.mjs probe.mjs /opt/
USER node
WORKDIR /replica
ENTRYPOINT ["ob"]
