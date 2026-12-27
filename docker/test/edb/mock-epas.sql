-- 在一般 PostgreSQL 18 補出 EPAS 的目錄欄位與假資料，給畫面驗收用；語法與行為不是真的 EPAS
-- 只能用在拋棄式容器；跑完後不能再建立 schema 與觸發器，要一起用時先跑 mock-bdr.sql

CREATE SCHEMA hr;
CREATE TABLE hr.employees (id integer PRIMARY KEY, name text NOT NULL, salary numeric(12, 2));
CREATE FUNCTION hr.plain_trigger() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$;
CREATE TRIGGER plain_audit BEFORE INSERT ON hr.employees FOR EACH ROW EXECUTE FUNCTION hr.plain_trigger();
CREATE TRIGGER compound_audit AFTER UPDATE ON hr.employees FOR EACH ROW EXECUTE FUNCTION hr.plain_trigger();
CREATE SCHEMA payroll;
CREATE SCHEMA "odd ""pkg""";
CREATE SCHEMA compound_audit_pkg;
CREATE SCHEMA sys;
CREATE FUNCTION payroll.raise_pay(id integer, percent numeric) RETURNS numeric LANGUAGE sql AS 'SELECT 1.0';
CREATE FUNCTION payroll.round_pay(amount numeric) RETURNS numeric LANGUAGE sql AS 'SELECT 1.0';
CREATE PROCEDURE payroll.close_month(month date) LANGUAGE sql AS 'SELECT 1';

ALTER TABLE pg_catalog.pg_namespace
    ADD COLUMN nspparent oid, ADD COLUMN nspobjecttype oid, ADD COLUMN nspcompoundtrigger boolean, ADD COLUMN nspsecdef boolean;
UPDATE pg_catalog.pg_namespace SET nspparent = 0, nspobjecttype = 0, nspcompoundtrigger = false, nspsecdef = true;
UPDATE pg_catalog.pg_namespace SET nspparent = 'hr'::regnamespace
WHERE nspname IN ('payroll', 'odd "pkg"', 'compound_audit_pkg');
UPDATE pg_catalog.pg_namespace SET nspcompoundtrigger = true WHERE nspname = 'compound_audit_pkg';
UPDATE pg_catalog.pg_namespace SET nspsecdef = false WHERE nspname = 'odd "pkg"';

ALTER TABLE pg_catalog.pg_trigger ADD COLUMN tgpackageoid oid;
UPDATE pg_catalog.pg_trigger SET tgpackageoid = 0;
UPDATE pg_catalog.pg_trigger SET tgpackageoid = (SELECT oid FROM pg_catalog.pg_namespace WHERE nspname = 'compound_audit_pkg')
WHERE tgname = 'compound_audit';

CREATE FUNCTION pg_catalog.edb_get_packageheaddef(oid) RETURNS text LANGUAGE sql AS $$
    SELECT E'\n    base_rate CONSTANT NUMBER := 1;\n    FUNCTION raise_pay(id INTEGER, percent NUMBER) RETURN NUMBER;\n'
$$;
CREATE FUNCTION pg_catalog.edb_get_packagebodydef(oid) RETURNS text LANGUAGE sql AS $$
    SELECT CASE WHEN (SELECT nspname FROM pg_catalog.pg_namespace WHERE oid = $1) = 'payroll' THEN
        E'\n    FUNCTION raise_pay(id INTEGER, percent NUMBER) RETURN NUMBER IS\n    BEGIN\n        RETURN percent;\n    END;\n' END
$$;

CREATE TABLE pg_catalog.edb_variable (varname name, varpackage oid, vartype oid, varaccess "char", varsrc text, varseq smallint);
INSERT INTO pg_catalog.edb_variable
SELECT v.name, 'payroll'::regnamespace, v.type::regtype, v.access::"char", NULL, v.seq
FROM (VALUES ('base_rate', 'numeric', '+', 1), ('last_run', 'timestamptz', '-', 2)) v(name, type, access, seq);

CREATE TABLE pg_catalog.pg_synonym (oid oid, synname name, synnamespace oid, synowner oid, synobjschema text, synobjname text, synlink text);
INSERT INTO pg_catalog.pg_synonym
SELECT s.oid, s.name, s.schema::regnamespace, 10, s.target_schema, s.target, s.link
FROM (VALUES (90001, 'emp', 'hr', 'hr', 'employees', NULL), (90002, 'emp', 'public', 'hr', 'employees', ''),
             (90003, 'far "emp"', 'hr', 'remote', 'employees', 'dblink1')) s(oid, name, schema, target_schema, target, link);

CREATE TABLE pg_catalog.edb_resource_group (oid oid, rgrpname name, rgrpcpuratelimit float8, rgrpdirtyratelimit float8);
INSERT INTO pg_catalog.edb_resource_group VALUES (91001, 'reports', 0.5, 6144), (91002, 'nightly', 0, 0);

CREATE TABLE sys.scheduler_0200_program (dsp_program_id integer, dsp_program_name text, dsp_program_type text,
    dsp_program_action text, dsp_number_of_arguments integer, dsp_enabled boolean, dsp_comments text);
INSERT INTO sys.scheduler_0200_program VALUES
    (1, 'refresh_report', 'PLSQL_BLOCK', 'BEGIN hr.refresh(); END;', 0, true, '每晚重算報表'),
    (2, 'raise_all', 'PROCEDURE', 'payroll.close_month', 1, false, NULL);
CREATE TABLE sys.scheduler_0300_schedule (dss_schedule_id integer, dss_schedule_name text, dss_start_date timestamptz,
    dss_end_date timestamptz, dss_repeat_interval text, dss_comments text);
INSERT INTO sys.scheduler_0300_schedule VALUES (1, 'every_night', now(), NULL, 'FREQ=DAILY;BYHOUR=2', NULL);
CREATE TABLE sys.scheduler_0400_job (dsj_job_id bigint, dsj_job_name text, dsj_enabled boolean, dsj_comments text,
    dsj_program_id integer, dsj_schedule_id integer);
INSERT INTO sys.scheduler_0400_job VALUES (1, 'nightly_report', true, NULL, 1, 1), (2, 'cleanup''s', false, NULL, NULL, NULL);
CREATE VIEW sys.dba_scheduler_jobs AS
SELECT j.dsj_job_name AS job_name, p.dsp_program_name AS program_name, s.dss_schedule_name AS schedule_name,
       CASE WHEN p.dsp_program_id IS NULL THEN 'PLSQL_BLOCK' END AS job_type,
       CASE WHEN p.dsp_program_id IS NULL THEN 'BEGIN DELETE FROM hr.logs; END;' END AS job_action,
       CASE WHEN s.dss_schedule_id IS NULL THEN 'FREQ=HOURLY' ELSE s.dss_repeat_interval END AS repeat_interval,
       upper(j.dsj_enabled::text) AS enabled
FROM sys.scheduler_0400_job j
LEFT JOIN sys.scheduler_0200_program p ON p.dsp_program_id = j.dsj_program_id
LEFT JOIN sys.scheduler_0300_schedule s ON s.dss_schedule_id = j.dsj_schedule_id;
CREATE TABLE sys.jobs (jobid bigint, jobnextrun timestamptz, jobcommand text, jobuser text);
INSERT INTO sys.jobs VALUES (1, now() + interval '9 hours', '', 'postgres');
CREATE TABLE sys.job_run_details (jobid bigint, runid bigint, username text, workerpid integer, status char(1), error text,
    scheduletime timestamptz, starttime timestamptz, endtime timestamptz);
INSERT INTO sys.job_run_details VALUES
    (1, 1, 'postgres', 100, 's', NULL, now() - interval '3 days', now() - interval '3 days', now() - interval '3 days' + interval '4 seconds'),
    (1, 2, 'postgres', 101, 'f', 'relation "hr.report" does not exist', now() - interval '2 days', now() - interval '2 days', now() - interval '2 days' + interval '1 second'),
    (1, 3, 'postgres', 102, 's', NULL, now() - interval '1 day', now() - interval '1 day', now() - interval '1 day' + interval '5 seconds');
