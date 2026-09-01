-- Which database engine serves a site. Sites created before this migration all
-- ran MariaDB, which is also the default for new ones.
ALTER TABLE sites ADD COLUMN db_engine TEXT NOT NULL DEFAULT 'mariadb';
