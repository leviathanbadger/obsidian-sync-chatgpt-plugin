FROM obsidian-mcp-writer:sync-test
COPY --chmod=755 cli.js /usr/local/lib/node_modules/obsidian-headless/cli.js
COPY mock-reader.mjs /opt/
COPY run.mjs /opt/test-author.mjs
ENV HOME=/private VAULT=Fixture OBSIDIAN_WRITER_ROLE=author
ENTRYPOINT ["node", "/opt/test-author.mjs"]
