FROM node:24-alpine
WORKDIR /app/account
ENV NODE_ENV=production DATA_DIR=/data BACKUP_DIR=/backups
# age encrypts the backups (src/backup.ts); the service itself has no dependencies.
RUN apk add --no-cache age
COPY account/package.json ./
COPY account/migrations ./migrations
COPY account/src ./src
COPY relay/src/address.ts /app/relay/src/address.ts
COPY docs/telemetry.md /app/docs/telemetry.md
COPY box/resources/usage/pricing/pricing_litellm_snapshot.json box/resources/usage/pricing/pricing_models_dev_snapshot.json box/resources/usage/pricing/pricing_supplement.json /app/box/resources/usage/pricing/
RUN mkdir -p /data /backups && chown node:node /data /backups
USER node
EXPOSE 8791
CMD ["node", "--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/server.ts"]
