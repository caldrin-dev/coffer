# Container image

The `Dockerfile` builds a small image (`FROM scratch`) holding one static
binary for `linux/arm64` or `linux/amd64`.

Releases through `v0.4.0` used `ghcr.io/pecheriere/coffer` and the
`pecheriere/coffer` repository identity for attestations.

New releases (a `vX.Y.Z` tag on `main`) publish the image as
`ghcr.io/caldrin-dev/coffer:X.Y.Z` for both platforms, after CI and the
dependency-age check pass again on the tagged commit, with a build-provenance
attestation. The tag must name the version in `Cargo.toml`, and a patch (`Z`
above 0) that changes the database migrations is refused. Before an image gets its
version, the release workflow starts it on an amd64 and an arm64 machine with a new
database, restricted as [below](#running-it), and waits for `coffer healthcheck` to
pass. The version is then put on that same digest, with no second build. Pin the
digest and verify the attestation before deploying:

```sh
docker buildx imagetools inspect ghcr.io/caldrin-dev/coffer:X.Y.Z   # the digest
gh attestation verify oci://ghcr.io/caldrin-dev/coffer@sha256:<digest> \
  --repo caldrin-dev/coffer --source-ref refs/tags/vX.Y.Z
```

Or build it yourself:

```sh
docker buildx build --platform linux/arm64 --load -t coffer:dev .
```

The builder cross-compiles, so either platform builds on either kind of host
without emulation.

## What the image provides

| | |
|---|---|
| Binary | `/coffer`; `ENTRYPOINT ["/coffer"]`, `CMD ["serve"]` |
| User | `65532:65532`, no shell |
| CA certificates | `/etc/ssl/certs/ca-certificates.crt`, copied from the builder's Alpine `ca-certificates-bundle`, to verify provider TLS certificates |
| Data | `VOLUME /data`, created with mode 0700 and owned by `65532:65532` |
| Environment | `COFFER_DATA_DIR=/data`, `COFFER_LISTEN=0.0.0.0:8080`, `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt` |
| Port | `8080` (plain HTTP) |
| Health check | `["CMD", "/coffer", "healthcheck"]` |

`COFFER_PUBLIC_URL` has no default: set it to the origin users open in their
browser. Every other variable in [configuration.md](configuration.md) can be
set too. The server writes only to `/data`, so it runs with a read-only root
filesystem and no capabilities.

## Running it

```sh
docker run -d --name coffer --stop-timeout 180 \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -v coffer-data:/data \
  -e COFFER_PUBLIC_URL=https://coffer.example.com \
  -p 127.0.0.1:8080:8080 \
  coffer:dev
```

The same with Compose:

```yaml
services:
  coffer:
    image: coffer:dev
    read_only: true
    cap_drop: [ALL]
    security_opt: [no-new-privileges:true]
    environment:
      COFFER_PUBLIC_URL: https://coffer.example.com
    volumes:
      - coffer-data:/data
    ports:
      - 127.0.0.1:8080:8080
    restart: unless-stopped
    stop_grace_period: 180s

volumes:
  coffer-data:
```

`docker stop` sends SIGTERM; coffer finishes in-flight requests, and any connection
being added, reconnected or removed, ends a rule being run at its next batch, and exits. That usually takes a moment, and never more
than 160 seconds: a slow bank connection can need that long to be saved or given up. Keep the
grace period of 180 seconds, which Docker otherwise sets to 10: a stop that cuts a new
connection short can lose the access the bank just gave.

### The data volume

coffer refuses to start when `/data` is accessible by group or others
(`data directory /data must not be accessible by group or others`). The
directory must be owned by `65532:65532` with mode 0700:

- A new, empty named volume gets both from the image the first time it is
  mounted, so nothing needs doing.
- For a bind mount, create the host directory first, for example
  `install -d -m 0700 -o 65532 -g 65532 /srv/coffer`.
- To fix an existing volume, change it from a throwaway container:

  ```sh
  docker run --rm -v coffer-data:/data alpine sh -c 'chown 65532:65532 /data && chmod 700 /data'
  ```

The volume holds the database and the server key. Keep it on persistent
storage and back it up (see below).

### Reverse proxy

coffer speaks plain HTTP and must sit behind a TLS-terminating reverse proxy
that serves exactly `COFFER_PUBLIC_URL`; the requirements are in
[configuration.md](configuration.md#reverse-proxy-and-tls). Inside the
container coffer binds every interface on port 8080, so publish that port
only where the proxy alone can reach it: on `127.0.0.1` as above, or on a
private Docker network shared with the proxy and not published at all.

### Plaid secret

Plaid needs `COFFER_PLAID_CLIENT_ID`, `COFFER_PLAID_ENV` and
`COFFER_PLAID_SECRET_FILE` (see [configuration.md](configuration.md#plaid)).
The secret is read from a file, which coffer refuses unless its mode is 0600
or stricter. Container file secrets are often mounted 0444 (Docker and
Compose secrets, Kubernetes secret volumes by default), and coffer refuses
those at startup. Do not loosen the check; provide a file with the right mode:

- A file in the data volume, written from standard input so the secret is on
  no command line (here fed from a secret manager's output):

  ```sh
  <secret-source> | docker run --rm -i -v coffer-data:/data alpine sh -c \
    'umask 077 && cat > /data/plaid-secret && chown 65532:65532 /data/plaid-secret'
  ```

  then set `COFFER_PLAID_SECRET_FILE=/data/plaid-secret`. The volume is then
  a secret too: back it up like the server key.
- Or a host file owned by `65532:65532` with mode 0600, bind-mounted
  read-only (`-v /srv/coffer-plaid-secret:/run/plaid-secret:ro`). The mode
  and owner are those of the host file.

A symlink is followed and the mode of its target is checked, so a mount that
links to a 0444 file is refused too. Every command that reads the
configuration needs the file: run `bootstrap-link`, `recover-admin`,
`backup` and `rebuild-net-worth` with `docker exec`, which uses the running container's environment
and mounts. A throwaway `docker run` for them must mount the file and set the
variables as well; `healthcheck` needs neither.

### Outbound network

To sync provider connections the container needs outbound https (port 443)
to the hosts in `COFFER_SIMPLEFIN_HOSTS`, and, when Plaid is configured, to
`sandbox.plaid.com` or `production.plaid.com` (the one `COFFER_PLAID_ENV`
selects). For exchange rates it needs the same to `data-api.ecb.europa.eu`,
unless `COFFER_FX_PROVIDER` is `none`, though a household with one currency
never contacts it. It needs nowhere else. The image
carries a CA bundle to verify their certificates, so no host mount is
needed. Enforce the allow-list outside the container too: route egress
through a proxy that allows `CONNECT` to those hosts only and pass it as
`HTTPS_PROXY`, or restrict the container's network with an SNI or firewall
allow-list. On a network with no DNS and no direct internet, where an SNI relay
you control forwards outbound TLS, pass its IP address as
`COFFER_EGRESS_RELAY` instead. Plaid Link runs in the member's browser, which must reach `cdn.plaid.com`
and Plaid's hosts; the container does not. Without any connection, coffer still serves everything except
syncing; see [configuration.md](configuration.md#outbound-network).

## Upgrading from 0.5.0

**Agent tokens holding the `review` area can do more after the upgrade**, without asking for a
passkey: merge two transactions coffer flagged as possible duplicates, say they are two purchases,
undo a merge, and link and unlink transfers, on the accounts they can write to. A merge deletes the
duplicate. Undoing it brings back what the bank reported, but not the notes, splits or other work it
discarded, nor a transaction entered by hand: only the audit log keeps those. To take this away,
remove the area under "Change permissions" on `/account`. That also ends categorizing and reviewing.

## Upgrading to 0.5.0

From 0.4.0. These also apply if you run the binary without a container.

1. **Stop 0.4.0, then back up** with 0.4.0's own image, so that nothing is recorded between the
   backup and the upgrade. The database migrates one way: 0.4.0 refuses to start on it
   afterwards, so going back means restoring this backup. Copy it off the volume, as
   [below](#operator-commands), and keep it.

   ```sh
   docker stop coffer
   docker run --rm -v coffer-data:/data -e COFFER_PUBLIC_URL=<url> <0.4.0 image> backup /data/before-0.5.0.db
   docker cp coffer:/data/before-0.5.0.db ./
   ```
2. **Check the server key.** The database now remembers which key it goes with, and `serve`
   refuses to start when it is missing or another one is there. A database from 0.4.0 has no
   record yet, so the first start records the key it finds, unless there are bank credentials and
   it opens none of them, and then it refuses: make sure it is the right one. If
   the key is lost for good, `replace-server-key --old-key-is-lost` goes on without it, ending
   every session, token and unused link
   ([what else it costs](configuration.md#a-missing-or-wrong-server-key)).
3. **Keep `COFFER_TIMEZONE` as it was** for the first start, and change the zone only at a
   later restart: the first start records it as the zone of the transactions already stored.
   It now takes only the zone names built into coffer. If yours is a name only your system
   knows, use the built-in name of the same zone.
4. **Use the new image name**, `ghcr.io/caldrin-dev/coffer`, and verify its attestation
   against `caldrin-dev/coffer`.
5. **Raise the stop grace period to 180 seconds** (`--stop-timeout 180`, or
   `stop_grace_period: 180s`).

### What changes for your data

- A safety floor of a fixed amount becomes the emergency fund target of its currency. One in
  months of outflows becomes a target in months for each currency in use. Check them with
  `getHouseholdSettings`.
- Planned outflows get a tier: bills and one-offs `must_pay`, budgets `flexible`, goals
  `saving_toward`.
- Agent tokens that could write (`write` and `admin` scope) get the `everything` area: they can
  still do what they did, and also what is new for their scope. `read` tokens stay read-only.
  Narrow them under "Change permissions" on `/account`. New writing tokens must name their areas.

### API changes that can break a 0.4.0 client

MCP clients see the same changes through the tools. The tools also answer pages of transactions
and batches in short form now, as text without `structuredContent`: ask for `view=full` for every
field.

- The safety floor is gone. `floor` is no longer answered by the forecast or the household
  settings, and is refused in `updateHouseholdSettings` and `whatIfForecast`. Read
  `emergency_fund` and `emergency_funds` instead; `whatIfForecast` takes `emergency_funds`.
- Renamed forecast codes: `cash_dips_below_floor` is now `cash_dips_below_emergency_fund`, and
  `months_floor_is_zero` is now `emergency_fund_months_is_zero`. The blocker `floor_not_set` is
  gone: a currency without a target gets the caution `emergency_fund_not_set`. There is a new
  blocker, `no_counted_account_in_currency`, and several new cautions.
- `dismissDuplicate` now requires a body naming the `candidates` you read, and answers 409 if
  they have changed.
- `deleteTransaction` now refuses unknown query parameters.
- `updatePlanItem`: a change to `amount`, `category`, `direction`, `spending` or `schedule`
  counts from `effective_from` (this month by default), and past months keep what they had. A
  budget's new schedule starts with its first date, and an `end_on` in the past takes away the
  dates since. A goal that is spent can't be moved to later dates: create a new goal (409).
- Recording a balance, an opening one included, is refused for a day after today.

## Operator commands

Run the other commands in the running container:

```sh
docker exec coffer /coffer bootstrap-link           # first-admin setup link
docker exec coffer /coffer recover-admin <username> # re-enroll link for a locked-out admin
docker exec coffer /coffer backup /data/<new-file>  # consistent copy of the database
```

On first start, with no admin yet, `serve` also logs the setup link
(`docker logs coffer`). The link is single-use and expires after
`COFFER_INVITE_TTL_MINUTES`.

`/data` is the only writable path in the container, so a backup is written
there first; the destination must not exist yet. Copy it out, then remove
it from a throwaway container, since the image has no `rm`:

```sh
docker exec coffer /coffer backup /data/backup-2026-01-31.db
docker cp coffer:/data/backup-2026-01-31.db ./
docker run --rm -v coffer-data:/data alpine rm /data/backup-2026-01-31.db
```

A backup contains credential public keys, token hashes and all financial
data, and not the server key; see [configuration.md](configuration.md#backups).
Without the key it goes with, the restored database is refused and the container
exits. `docker logs coffer` shows why, in a plain text line starting `coffer:`;
with `restart: unless-stopped`, as in the Compose file above, the container
restarts in a loop and repeats it. If that key is lost for good, `docker exec`
has nothing to run in: stop the container and use a throwaway one with the same
volumes and variables, first without the flag to read what stops working (see
[configuration.md](configuration.md#a-missing-or-wrong-server-key)):

```sh
docker run --rm -v coffer-data:/data -e COFFER_PUBLIC_URL=<url> <image> replace-server-key
```

If the server's key is not in the data volume, the command needs the same
`COFFER_SECRET_KEY_FILE` and the mount that holds it, or it looks at another file
and reports a key as lost that isn't. For a key kept in a host directory:

```sh
docker run --rm -v coffer-data:/data \
  -v /srv/coffer-key:/run/coffer-key \
  -e COFFER_SECRET_KEY_FILE=/run/coffer-key/secret.key \
  -e COFFER_PUBLIC_URL=<url> <image> replace-server-key
```
