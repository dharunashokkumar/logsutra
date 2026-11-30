-- One flag per entry of param_names.
ALTER TABLE templates ADD COLUMN param_sensitive boolean[] NOT NULL DEFAULT '{}';

-- Retention and the hourly series both select by time.
CREATE INDEX template_counts_minute ON template_counts (bucket_minute);
