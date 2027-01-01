# Getting started

This page runs FastProof on your machine, creates a project and uploads a first report. It takes about ten
minutes. You need Docker (or Podman) and `openssl`; the `curl` examples here and in the guides read JSON
answers with [`jq`](https://jqlang.org/).

FastProof always needs PostgreSQL (14 to 18; 18 is recommended). Attachments go to an S3-compatible bucket or,
for a single replica, to a directory.

## Create an admin token

FastProof never runs without authentication. For a first start, give it a static admin token. The token file
holds only the SHA-256 hash of the token, so the file itself is not a secret:

```sh
mkdir fastproof-demo && cd fastproof-demo
export FASTPROOF_TOKEN="$(openssl rand -hex 32)"
printf 'admin:admin:sha256:%s\n' "$(printf %s "$FASTPROOF_TOKEN" | sha256sum | cut -d' ' -f1)" > admin-tokens
chmod 0644 admin-tokens
echo "$FASTPROOF_TOKEN"
```

Keep the printed token: it is the `Authorization: Bearer` value for the API and the CLI. The line format is
`name:role:sha256:<hex>`; see [Security](../operations/security.md) for roles. After the first start you can
create managed tokens with an expiry and drop the static one.

## Option 1: Docker with a directory for attachments

The smallest setup: one PostgreSQL container and FastProof storing attachments in a volume.

```sh
docker network create fastproof

docker run -d --name fastproof-db --network fastproof \
  -e POSTGRES_USER=fastproof -e POSTGRES_PASSWORD=fastproof -e POSTGRES_DB=fastproof \
  -v fastproof-db:/var/lib/postgresql \
  docker.io/library/postgres:18.7-trixie

docker run -d --name fastproof --network fastproof \
  -p 127.0.0.1:8080:8080 -p 127.0.0.1:9090:9090 \
  -e FASTPROOF_DATABASE_URL=postgres://fastproof:fastproof@fastproof-db:5432/fastproof \
  -e FASTPROOF_BLOB_BACKEND=fs \
  -e FASTPROOF_ADMIN_TOKENS_FILE=/etc/fastproof/admin-tokens \
  -e FASTPROOF_LOG_FORMAT=text \
  -v "$PWD/admin-tokens:/etc/fastproof/admin-tokens:ro" \
  -v fastproof-blobs:/var/lib/fastproof \
  docker.io/franshub/fastproof:0.2.3
```

FastProof runs its database migrations at start (`FASTPROOF_MIGRATE=auto`, guarded by an advisory lock).
Check that it is ready:

```sh
curl -fsS http://localhost:9090/readyz
```

`/readyz` answers 200 once PostgreSQL is reachable, the schema is at the expected version and the blob store
is writable. Open <http://localhost:8080/> for the UI.

Two warnings in `docker logs fastproof` are expected with this setup:

- `PostgreSQL is not reachable yet; waiting` while the database container is still starting; FastProof retries
  for up to five minutes.
- `FASTPROOF_MEDIA_URL_KEY is not set`: media URLs (videos, traces) are signed with a key of this process, so
  they stop working when it restarts and work only on the replica that issued them. That is fine for one
  container; for anything longer-lived set the variable (at least 16 characters, the same on every replica), as
  Option 2 does. See [Configuration](../operations/configuration.md#media-url-signing-keys).

## Sign in to the UI

Without single sign-on, the UI opens a sign-in page: paste the admin token printed above under **Use an API
token**. The token stays in that browser tab only (session storage, gone when the tab closes) and is sent as
`Authorization: Bearer` with every API call; **Sign out** in the account menu forgets it. Later, create
personal tokens with an expiry under **API tokens**, or configure OIDC
([Configuration](../operations/configuration.md)) and the page offers **Sign in with SSO** as well.

While signed in with a token, opening HTML or SVG attachments in a sandboxed tab is not available (it needs a
browser session); download those files instead.

Playwright traces are offered as a download with the command `npx playwright show-trace <file>`. To open them in the
browser, give the trace viewer a host name of its own. For a local try, add
`-e FASTPROOF_PUBLIC_URL=http://localhost:8080 -e FASTPROOF_TRACE_VIEWER_URL=http://traces.localhost:8080` to the
`docker run` command (browsers resolve `*.localhost` to your machine). See
[Trace viewer](../operations/security.md#trace-viewer).

## Option 2: Docker Compose with PostgreSQL and Garage

[Garage](https://garagehq.deuxfleurs.fr/) is a small S3-compatible server. With it, attachments live in a
bucket exactly as they would in production. If Option 1 is still running, remove it first: both bind
`127.0.0.1:8080` and `127.0.0.1:9090`.

```sh
docker rm -f fastproof fastproof-db
```

Download the two example files next to `admin-tokens`:

- [docker-compose.yaml](../examples/docker-compose.yaml)
- [garage.toml](../examples/garage.toml)

Create `.env` with the Garage secrets and start everything:

```sh
cat > .env <<EOF
GARAGE_RPC_SECRET=$(openssl rand -hex 32)
S3_ACCESS_KEY=GK$(openssl rand -hex 12)
S3_SECRET_KEY=$(openssl rand -hex 32)
MEDIA_URL_KEY=$(openssl rand -hex 32)
EOF
docker compose up -d
docker compose logs -f fastproof
```

Garage creates the access key and the `fastproof` bucket on its first start (`--single-node
--default-bucket`). Garage is AGPL-3.0 licensed; FastProof only talks to it over the S3 API.

The example turns on [direct uploads](direct-uploads.md) over plain http
(`FASTPROOF_DIRECT_UPLOAD_ALLOW_HTTP: "true"`): large attachments go from the CLI straight to Garage at
`http://garage:3900`, an address only containers on the Compose network reach. Clients that cannot reach it send
attachments through the server instead, without any setting. In production, give the bucket an https endpoint
(`FASTPROOF_S3_PUBLIC_ENDPOINT`) and drop `FASTPROOF_DIRECT_UPLOAD_ALLOW_HTTP`; with neither, FastProof logs
`direct uploads are off: upload URLs would use http` once and sends every attachment through the server. The
only warning to expect at start is `PostgreSQL is not reachable yet` while the database starts.

## Create a project

Projects are the unit of access control; launches and results belong to one project. The key is lowercase
letters, digits and dashes:

```sh
curl -fsS -X POST http://localhost:8080/api/v1/projects \
  -H "Authorization: Bearer $FASTPROOF_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"key":"web","name":"Web shop","description":"Browser and API tests of the shop"}'
```

## Upload the first report

The `fastproof` binary is also the CLI. Without installing anything, run it from the same image, on the Docker
network of the server, so that it reaches the server by its name. No reports at hand? Download the sample
[junit.xml](../examples/junit.xml) (five tests of a made-up shop: three pass, one fails, one is skipped) into
the current directory.

=== "Option 1 (docker run)"

    ```sh
    docker run --rm --network fastproof \
      -e FASTPROOF_URL=http://fastproof:8080 \
      -e FASTPROOF_TOKEN -e FASTPROOF_PROJECT=web \
      -v "$PWD:/work:ro" -w /work \
      docker.io/franshub/fastproof:0.2.3 upload junit.xml
    ```

=== "Option 2 (Docker Compose)"

    ```sh
    docker run --rm --network fastproof_default \
      -e FASTPROOF_URL=http://fastproof:8080 \
      -e FASTPROOF_TOKEN -e FASTPROOF_PROJECT=web \
      -v "$PWD:/work:ro" -w /work \
      docker.io/franshub/fastproof:0.2.3 upload junit.xml
    ```

    `fastproof_default` is the network Docker Compose creates for the project `fastproof`.

The summary ends with the launch:

```text
launch #1 web 2026-12-01 10:00 [finished]: 5 results, 3 passed, 1 failed, 0 broken, 1 skipped, 0 flaky
```

Replace `junit.xml` with `allure-results` (or any other report file or directory) to upload your own reports.
Do not use `--network host` with `FASTPROOF_URL=http://localhost:8080`: on Docker Desktop for Mac and Windows
the host network is the one of Docker's virtual machine, not of your computer, so the CLI does not reach the
server that way. A CLI outside Docker (see [Install the CLI](#install-the-cli)) uses
`FASTPROOF_URL=http://localhost:8080`.

The CLI creates a launch, uploads the directory as one archive, waits until the server has processed it,
finishes the launch and prints a summary. With an external id (`FASTPROOF_LAUNCH`, `--launch`, or the id
derived in CI) the launch is shared by several commands instead: the upload joins it, returns as soon as the
upload is queued, and the launch stays open until `fastproof launch finish` (see
[CI recipes](ci-recipes.md)). `--finish` and `--no-finish` override the default.
`--wait` (and the default for an own launch) waits until the results are stored, not only until the upload is
processed: with a streaming deployment the writers store them a moment later, so the summary is printed when the
launch holds the uploaded results. It waits at most `--timeout` seconds (600 by default) and prints a warning that
the counts are not final when that runs out.

Any report format works the same way: a `junit.xml` file, a CTRF `ctrf-report.json`, a Playwright
`results.json` or a directory of them. See [Report formats](formats.md).

!!! tip "Reports of your own tests"
    Run any test suite with the Allure adapter of your framework (for example `allure-pytest` with
    `pytest --alluredir=allure-results`) or with a JUnit reporter, then upload the output.

## Install the CLI

The CLI is a static Linux binary inside the image. Copy it out once:

```sh
id=$(docker create docker.io/franshub/fastproof:0.2.3)
docker cp "$id:/usr/local/bin/fastproof" ./fastproof
docker rm "$id"
./fastproof version
```

Or add it to your CI image:

```dockerfile
COPY --from=docker.io/franshub/fastproof:0.2.3 /usr/local/bin/fastproof /usr/local/bin/fastproof
```

## Run the server without a container

The same binary runs the server with `fastproof serve` (`fastproof` without a command prints the help; the
container image adds `serve` itself). Point the attachment and spool directories at places the user can write
to, because the defaults are system paths (`/var/lib/fastproof/blobs`, `/tmp/fastproof`):

```sh
export FASTPROOF_DATABASE_URL=postgres://fastproof:fastproof@localhost:5432/fastproof
export FASTPROOF_ADMIN_TOKENS_FILE="$PWD/admin-tokens"
export FASTPROOF_BLOB_DIR="$PWD/data/blobs"
export FASTPROOF_SPOOL_DIR="$PWD/data/spool"
export FASTPROOF_LISTEN=127.0.0.1:8080 FASTPROOF_OPS_LISTEN=127.0.0.1:9090
export FASTPROOF_LOG_FORMAT=text
./fastproof serve
```

All settings are on [Configuration](../operations/configuration.md).

## Next steps

- [CI recipes](ci-recipes.md): upload from GitLab CI, GitHub Actions and Jenkins, live with `fastproof watch`.
- [Concepts](concepts.md): how launches, shards, retries and flaky tests work.
- [Helm chart](../operations/helm.md): run FastProof in Kubernetes.
- [Configuration](../operations/configuration.md): every setting.
