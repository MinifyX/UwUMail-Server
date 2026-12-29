-- How many entries a built-in list has that is kept as a file, not in `feed_entries`: NULL for the others.
ALTER TABLE feed_state ADD COLUMN entries INTEGER;
