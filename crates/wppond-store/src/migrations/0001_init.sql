CREATE TABLE sites (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    name           TEXT NOT NULL UNIQUE,
    domain         TEXT NOT NULL UNIQUE,
    path           TEXT NOT NULL,
    php_version    TEXT NOT NULL,
    web_server     TEXT NOT NULL DEFAULT 'nginx',
    db_version     TEXT NOT NULL,
    db_name        TEXT NOT NULL,
    http_port      INTEGER NOT NULL,
    https_port     INTEGER NOT NULL,
    status         TEXT NOT NULL DEFAULT 'stopped',
    xdebug_enabled INTEGER NOT NULL DEFAULT 0,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    CHECK (http_port  BETWEEN 1 AND 65535),
    CHECK (https_port BETWEEN 1 AND 65535)
);
CREATE UNIQUE INDEX idx_sites_http_port  ON sites(http_port);
CREATE UNIQUE INDEX idx_sites_https_port ON sites(https_port);

CREATE TABLE services (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    site_id INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    kind    TEXT NOT NULL,
    pid     INTEGER,
    port    INTEGER,
    status  TEXT NOT NULL DEFAULT 'stopped',
    UNIQUE (site_id, kind)
);
CREATE INDEX idx_services_site ON services(site_id);

CREATE TABLE blueprints (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT NOT NULL UNIQUE,
    php_version   TEXT NOT NULL,
    wp_version    TEXT NOT NULL,
    plugins_json  TEXT NOT NULL DEFAULT '[]',
    settings_json TEXT NOT NULL DEFAULT '{}'
);
