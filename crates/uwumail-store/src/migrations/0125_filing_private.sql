-- Filing documents to the local network has a switch of its own (`filing.allow_private`, docs/jmap-uwudocs.md).
-- Until now the one for people's own AI providers counted; where that is on, filing keeps working.
INSERT INTO settings (key, value)
SELECT 'config.overlay', '{"filing":{"allow_private":true}}'
FROM settings
WHERE key = 'assist.policy' AND CASE WHEN json_valid(value) THEN value ->> '$.allowPersonalPrivate' END = 1
ON CONFLICT (key) DO UPDATE SET value = json_set(
    value,
    '$.filing', json(coalesce(value -> '$.filing', '{}')),
    '$.filing.allow_private', json('true')
) WHERE json_valid(value) AND value -> '$.filing.allow_private' IS NULL;
