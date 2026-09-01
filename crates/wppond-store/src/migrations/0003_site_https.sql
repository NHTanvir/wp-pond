-- Whether a site is served over HTTPS.
--
-- Defaults to 1 for rows that already exist: every site created before this
-- migration was provisioned with https URLs written into its wp-config.php, and
-- flipping them to http here would leave the stored scheme disagreeing with the
-- site's own configuration. New sites are created http-only by the application,
-- so nothing has to be trusted before a site will load.
ALTER TABLE sites ADD COLUMN https INTEGER NOT NULL DEFAULT 1;
