-- 内容哈希标识文件。游戏补写结算会改写文件头，不能按二进制前缀判断同局。
-- 仅在有相同文件名和完整对局身份时折叠旧快照，保留文件、备份和原有标记。
CREATE INDEX IF NOT EXISTS objects_name ON objects(name);
CREATE VIEW IF NOT EXISTS settled_revisions AS
SELECT a.hash AS previous, b.hash AS final
FROM objects a
JOIN objects b ON b.name=a.name AND b.bytes>a.bytes
JOIN summaries x ON x.hash=a.hash
JOIN summaries y ON y.hash=b.hash
WHERE json_extract(x.brief,'$.state') IN ('无结算','仅文件头')
  AND json_extract(y.brief,'$.state')='战报可用'
  AND length(json_extract(x.brief,'$.stamp'))=19
  AND json_extract(x.brief,'$.stamp')=json_extract(y.brief,'$.stamp')
  AND nullif(json_extract(x.brief,'$.owner'),'')=json_extract(y.brief,'$.owner')
  AND nullif(json_extract(x.brief,'$.ship.key'),'')=json_extract(y.brief,'$.ship.key')
  AND nullif(json_extract(x.brief,'$.mapKey'),'')=json_extract(y.brief,'$.mapKey')
  AND json_extract(x.brief,'$.build')=json_extract(y.brief,'$.build');
