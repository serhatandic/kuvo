FROM node:24-alpine
WORKDIR /app
ENV NODE_ENV=production DATA_DIR=/data BACKUP_DIR=/backups
# age encrypts the backups (src/backup.ts); the service itself has no dependencies.
RUN apk add --no-cache age
COPY package.json ./
COPY migrations ./migrations
COPY src ./src
RUN mkdir -p /data /backups && chown node:node /data /backups
USER node
EXPOSE 8791
CMD ["node", "--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/server.ts"]
