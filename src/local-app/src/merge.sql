BEGIN;
INSERT OR IGNORE INTO trash SELECT hash FROM prior.trash;
INSERT OR IGNORE INTO objects SELECT * FROM prior.objects;
INSERT OR IGNORE INTO locations SELECT * FROM prior.locations;
INSERT OR IGNORE INTO copies SELECT * FROM prior.copies;
INSERT OR IGNORE INTO marks SELECT * FROM prior.marks;
INSERT INTO summaries SELECT * FROM prior.summaries WHERE true
ON CONFLICT(hash) DO UPDATE SET brief=excluded.brief,detail=excluded.detail,level=excluded.level
WHERE excluded.level>summaries.level AND (excluded.detail IS NOT NULL OR summaries.detail IS NULL);
COMMIT;
