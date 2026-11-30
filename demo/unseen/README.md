# Unseen sources

Two log sources that no builtin format matches. They are started live in the demo, so the
gateway has to learn their format (S2). Both run on `alpine:3.22`, which is already in the
stack, so `make unseen` downloads nothing at the venue.

| Service | Script | What it prints |
|---|---|---|
| `demo-groundstation` | `groundstation.sh` | synthetic ground-station telemetry, about 5 lines/s |
| `demo-zookeeper` | `zookeeper.sh` | LogHub `Zookeeper_2k.log` replayed with current timestamps, 3 lines/s, looping |

```
cp -n .env.example .env                  # once; every make target that runs compose reads it
make unseen                              # docker compose --profile unseen up -d
docker compose -f deploy/docker-compose.yml --project-directory deploy --profile unseen down
```

Ground-station lines look like this. Stations, satellites and operator ids are all fictional.
`OP=` is the operator on shift, which the AI should flag as sensitive:

```
GS-07|2026-12-05 10:15:02.123|SAT=CARTO-3|AZ=123.4|EL=45.1|SNR=12.3dB|EVT=LOCK_ACQUIRED|OP=op_3fa91c
```

Each station keeps the same satellite and operator for a while. About 8% of events are errors
(`CRC_ERROR`, `SNR_LOW`, `ANTENNA_FAULT`, `DOWNLINK_TIMEOUT`).

Settings (environment): `GS_RATE`, `GS_COUNT`, `ZK_RATE`, `ZK_COUNT`, `ZK_FILE`. A count of 0
means run forever, and a rate of 0 means no pause. `crates/sutra-ai/tests/unseen_sources.rs`
runs both scripts and checks that no builtin format reaches the 0.8 detection threshold, and
that the mock fixture `fixtures/llm/learn_demo-groundstation.json` matches the generator.

The Zookeeper data is from [LogHub](https://github.com/logpai/loghub) and is used under the
licence in `fixtures/loghub/LICENSE`.
