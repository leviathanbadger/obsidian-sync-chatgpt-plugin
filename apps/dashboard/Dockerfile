FROM node:22-bookworm-slim AS build
WORKDIR /app
RUN npm install --global pnpm@10.9.0
COPY package.json pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY . .
RUN pnpm build

FROM node:22-bookworm-slim
WORKDIR /app
COPY --from=build /app/dist/browser dist/browser
COPY package.json server.ts queries.ts ./
COPY src/model.ts src/model.ts
USER 65534:65534
CMD ["node", "--experimental-strip-types", "server.ts"]
