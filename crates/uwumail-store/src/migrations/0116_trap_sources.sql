-- Which sending networks caught a trap block entry (docs/honeypot.md): a link, a text digest or a
-- sender domain only counts once two different networks were caught with it, so one attacker
-- cannot list a shop's domain or a newsletter on their own. A sender domain also needs two days.
-- At most two rows per entry: that is all the check needs.
CREATE TABLE trap_block_sources (
    kind    TEXT NOT NULL,
    value   TEXT NOT NULL,
    network TEXT NOT NULL,
    day     INTEGER NOT NULL,
    PRIMARY KEY (kind, value, network)
) WITHOUT ROWID;

-- How often a sending network taught the spam filter through a trap on one day: a few times at most.
CREATE TABLE trap_learned (
    network TEXT PRIMARY KEY,
    day     INTEGER NOT NULL,
    count   INTEGER NOT NULL
) WITHOUT ROWID;
