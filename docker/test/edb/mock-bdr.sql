-- 在一般 PostgreSQL 補出 PGD 5 的檢視與假資料，給畫面驗收用；不是真的叢集
-- `bdr` 擴充套件的那一列直接寫進系統目錄，只能用在拋棄式容器

CREATE SCHEMA bdr;
INSERT INTO pg_catalog.pg_extension (oid, extname, extowner, extnamespace, extrelocatable, extversion)
SELECT 92001, 'bdr', 10, 'bdr'::regnamespace, false, '5.6.0';

CREATE TABLE bdr.node_group_summary (node_group_name name, parent_group_name name, node_group_type text, location name);
INSERT INTO bdr.node_group_summary VALUES ('top', NULL, 'global', NULL), ('dc1', 'top', 'data', 'taipei'), ('dc2', 'top', 'data', 'tokyo');
CREATE TABLE bdr.node_summary (node_id oid, node_name name, node_group_name name, node_kind_name text, peer_state_name text, peer_target_state_name text);
INSERT INTO bdr.node_summary VALUES (1, 'node-a', 'dc1', 'data', 'ACTIVE', 'ACTIVE'), (2, 'node-b', 'dc1', 'data', 'ACTIVE', 'ACTIVE'),
    (3, 'node-c', 'dc2', 'data', 'CATCHUP', 'ACTIVE'), (4, 'witness', 'dc2', 'witness', 'ACTIVE', 'ACTIVE');
CREATE TABLE bdr.local_node (node_id oid);
INSERT INTO bdr.local_node VALUES (1);
CREATE VIEW bdr.local_node_summary AS SELECT n.* FROM bdr.node_summary n JOIN bdr.local_node USING (node_id);
CREATE TABLE bdr.node_slots (origin_name name, target_name name, state text, active boolean, is_group_slot boolean,
    replay_lag interval, replay_lag_bytes bigint);
INSERT INTO bdr.node_slots VALUES ('node-a', 'node-b', 'streaming', true, false, '120 milliseconds', 2048),
    ('node-a', 'node-c', 'catchup', true, false, '95 seconds', 734003200), ('node-a', 'witness', NULL, false, false, NULL, NULL),
    ('node-a', 'group', NULL, true, true, NULL, NULL);
CREATE TABLE bdr.settings (slow boolean);
INSERT INTO bdr.settings VALUES (false);
-- 把 slow 改成 true 就模擬其他節點沒有回應
CREATE FUNCTION bdr.wait() RETURNS boolean LANGUAGE sql VOLATILE AS
    'SELECT CASE WHEN slow THEN pg_catalog.pg_sleep(30) IS NOT NULL ELSE true END FROM bdr.settings';
CREATE VIEW bdr.group_versions_details AS
SELECT n.node_id, n.node_name, '18.1'::text AS postgres_version, CASE n.node_id WHEN 3 THEN '5.5.1' ELSE '5.6.0' END AS bdr_version
FROM bdr.node_summary n WHERE bdr.wait();
CREATE VIEW bdr.group_raft_details AS
SELECT n.node_id, n.node_name, 'top'::name AS node_group_name, CASE n.node_id WHEN 1 THEN 'RAFT_LEADER' ELSE 'RAFT_FOLLOWER' END AS state,
       4 AS voting_nodes
FROM bdr.node_summary n WHERE bdr.wait();
CREATE TABLE bdr.stat_raft_state (group_name name, leader_name name, nvoting_nodes integer, raft_stat text);
INSERT INTO bdr.stat_raft_state VALUES ('top', 'node-a', 4, 'RAFT_LEADER');
