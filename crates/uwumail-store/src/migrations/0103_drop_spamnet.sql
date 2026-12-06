-- The Spam-Netz is gone: its tables, its stored state and its settings go with it.
DROP INDEX IF EXISTS spamnet_queue_once;
DROP INDEX IF EXISTS spamnet_features_created;
DROP TABLE IF EXISTS spamnet_queue;
DROP TABLE IF EXISTS spamnet_features;
DROP TABLE IF EXISTS spamnet_list;
DELETE FROM settings WHERE key LIKE 'spamnet.%';
-- The admin panel's overlay keeps the switches as nested JSON.
UPDATE settings SET value = json_remove(value, '$.spamnet', '$.egress.spamnet')
WHERE key = 'config.overlay' AND json_valid(value);
