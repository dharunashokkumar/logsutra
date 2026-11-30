CREATE TABLE formats (
    id         text PRIMARY KEY,
    spec       jsonb NOT NULL,
    origin     text NOT NULL,
    llm_model  text,
    learn_ms   bigint,
    learned_at timestamptz
);

CREATE TABLE sources (
    service    text NOT NULL,
    host       text NOT NULL,
    format_id  text REFERENCES formats (id),
    status     text NOT NULL,
    lines      bigint NOT NULL DEFAULT 0,
    match_rate double precision NOT NULL DEFAULT 0,
    last_seen  timestamptz NOT NULL,
    PRIMARY KEY (service, host)
);

CREATE TABLE templates (
    id          text PRIMARY KEY,
    format_id   text NOT NULL,
    template    text NOT NULL,
    version     integer NOT NULL DEFAULT 1,
    param_names text[] NOT NULL DEFAULT '{}',
    count       bigint NOT NULL DEFAULT 0,
    first_seen  timestamptz NOT NULL,
    last_seen   timestamptz NOT NULL
);

CREATE TABLE template_counts (
    template_id   text NOT NULL REFERENCES templates (id) ON DELETE CASCADE,
    bucket_minute timestamptz NOT NULL,
    count         bigint NOT NULL,
    PRIMARY KEY (template_id, bucket_minute)
);

CREATE TABLE incidents (
    id      text PRIMARY KEY,
    source  text NOT NULL,
    started timestamptz NOT NULL,
    ended   timestamptz,
    facts   jsonb NOT NULL,
    summary jsonb,
    status  text NOT NULL
);

CREATE TABLE drain_snapshots (
    format_id text PRIMARY KEY,
    snapshot  jsonb NOT NULL,
    taken_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE llm_cache (
    key      text PRIMARY KEY,
    response jsonb NOT NULL,
    created  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE llm_usage (
    day    date PRIMARY KEY,
    calls  integer NOT NULL DEFAULT 0,
    tokens bigint NOT NULL DEFAULT 0
);
