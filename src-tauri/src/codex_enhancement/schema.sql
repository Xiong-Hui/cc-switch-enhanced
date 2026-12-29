-- 独立版本表，绝不修改官方供应商库。
PRAGMA journal_mode=WAL;
BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS enhancement_settings(id INTEGER PRIMARY KEY,data TEXT NOT NULL);
-- 迁移前保留旧总开关及供应商设置，升级不丢失原始偏好。
CREATE TABLE IF NOT EXISTS enhancement_migration_backups(version INTEGER PRIMARY KEY,data TEXT NOT NULL);
-- 旧版表仅保留存储兼容，当前版本不再读取或写入模板和模型覆盖。
CREATE TABLE IF NOT EXISTS policy_templates(id TEXT PRIMARY KEY,data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS provider_policies(id TEXT PRIMARY KEY,data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_policies(provider TEXT,model TEXT,data TEXT NOT NULL,PRIMARY KEY(provider,model));
CREATE TABLE IF NOT EXISTS worker_sessions(id TEXT PRIMARY KEY,data TEXT NOT NULL,updated INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS worker_tasks(id TEXT PRIMARY KEY,worker TEXT,data TEXT NOT NULL,updated INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS worker_events(seq INTEGER PRIMARY KEY,task TEXT,kind TEXT,data TEXT,created INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS worker_results(task TEXT PRIMARY KEY,data TEXT,created INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS approval_records(task TEXT PRIMARY KEY,decision TEXT,created INTEGER DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS fold_states(key TEXT PRIMARY KEY,data TEXT,expires INTEGER,provider TEXT);
CREATE TABLE IF NOT EXISTS fold_records(id INTEGER PRIMARY KEY,provider TEXT,model TEXT,worker INTEGER,before INTEGER,after INTEGER,compatible INTEGER,created INTEGER DEFAULT(unixepoch()));
INSERT OR IGNORE INTO schema_migrations VALUES(1);
COMMIT;
