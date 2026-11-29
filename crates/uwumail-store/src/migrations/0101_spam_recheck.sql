-- 0.39.0 weighs blocklist hits and learned bonuses differently. Mail of the last weeks that
-- reached an inbox under the old weights is looked at once more after the update; the server
-- removes this marker when it is done (docs/spam-filter.md).
INSERT INTO settings (key, value) VALUES ('spam.recheck', 'pending')
ON CONFLICT (key) DO NOTHING;
