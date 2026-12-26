//! 物件操作面板：依物件種類列出操作，預覽語句後執行

use crate::i18n::{t, tf, server_text};
use leptos::{prelude::*, task::spawn_local};
use pgmote_shared::{ApiError, DdlApplied, DdlPreview, FieldError, JobInfo};
use serde_json::{Map, Value};

use super::{ObjectRef, Ws, create_view::TYPES};
use crate::{api, ui::ErrorBox};
use crate::icons::Icon;

/// 欄位的輸入方式與送出格式
#[derive(Clone, Copy, PartialEq)]
enum Ty {
    /// 必填文字
    Text,
    /// 選填文字，空白送 null
    Opt,
    /// 必填多行文字
    Area,
    /// 選填多行文字
    OptArea,
    /// 選填整數
    Num,
    Bool,
    /// 不變、是、否
    Tri,
    /// 下拉選單，第一項為預設值；空字串送 null
    Pick(&'static [(&'static str, &'static str)]),
    /// 每行一項
    Lines,
    /// 逗號分隔
    Csv,
    /// 密碼：畫面遮蔽，空字串送 null
    Secret,
}

struct Field {
    key: &'static str,
    label: &'static str,
    ty: Ty,
    /// 少用的欄位，收在「更多選項」
    more: bool,
}

const fn f(key: &'static str, label: &'static str, ty: Ty) -> Field {
    Field { key, label, ty, more: false }
}

const fn m(key: &'static str, label: &'static str, ty: Ty) -> Field {
    Field { key, label, ty, more: true }
}

pub struct Op {
    action: &'static str,
    label: &'static str,
    danger: bool,
    fields: &'static [Field],
}

const fn op(action: &'static str, label: &'static str, fields: &'static [Field]) -> Op {
    Op { action, label, danger: false, fields }
}

const NAME: Field = f("name", "名稱", Ty::Text);

const GRANTEES: Field = f("roles", "授權對象（逗號分隔，可填 PUBLIC）", Ty::Csv);
const GRANT: Op = op(
    "grant_privileges",
    "授權或撤銷",
    &[
        f("privileges", "權限（逗號分隔，例如 SELECT, INSERT 或 ALL）", Ty::Csv),
        GRANTEES,
        f("grant_option", "允許轉授（WITH GRANT OPTION）", Ty::Bool),
        f("revoke", "改為撤銷這些權限", Ty::Bool),
    ],
);
const GRANT_COLUMNS: Op = op(
    "grant_privileges",
    "授權或撤銷",
    &[
        f("privileges", "權限（逗號分隔，例如 SELECT, INSERT 或 ALL）", Ty::Csv),
        GRANTEES,
        f("columns", "只限這些欄位（逗號分隔，留空為整張表）", Ty::Csv),
        f("grant_option", "允許轉授（WITH GRANT OPTION）", Ty::Bool),
        f("revoke", "改為撤銷這些權限", Ty::Bool),
    ],
);
const GRANT_SCHEMA: Op = op(
    "grant_privileges",
    "授權或撤銷",
    &[
        f(
            "scope",
            "範圍",
            Ty::Pick(&[
                ("object", "schema 本身（USAGE、CREATE）"),
                ("all_tables", "schema 內全部資料表與檢視"),
                ("all_sequences", "schema 內全部序列"),
                ("all_functions", "schema 內全部函式與程序"),
            ]),
        ),
        f("privileges", "權限（逗號分隔，例如 SELECT, INSERT 或 ALL）", Ty::Csv),
        GRANTEES,
        f("grant_option", "允許轉授（WITH GRANT OPTION）", Ty::Bool),
        f("revoke", "改為撤銷這些權限", Ty::Bool),
    ],
);
const DEFAULT_PRIVILEGES: Op = op(
    "default_privileges",
    "預設權限（之後新建的物件）",
    &[
        f(
            "scope",
            "物件類別",
            Ty::Pick(&[("tables", "資料表"), ("sequences", "序列"), ("functions", "函式"), ("types", "型別")]),
        ),
        f("privileges", "權限（逗號分隔或 ALL）", Ty::Csv),
        GRANTEES,
        f("for_role", "建立者角色（留空為目前角色）", Ty::Opt),
        f("revoke", "改為撤銷", Ty::Bool),
    ],
);
const CREATE_ROLE: Op = op(
    "create_role",
    "建立角色",
    &[
        NAME,
        f("login", "可登入（LOGIN）", Ty::Bool),
        f("password", "密碼（留空不設定）", Ty::Secret),
        f("superuser", "超級使用者", Ty::Bool),
        f("createdb", "可建立資料庫", Ty::Bool),
        f("createrole", "可建立角色", Ty::Bool),
        f("replication", "可複寫", Ty::Bool),
        f("bypassrls", "略過資料列安全性", Ty::Bool),
        f("connection_limit", "連線上限（-1 不限）", Ty::Num),
        f("valid_until", "密碼有效期限，例如 2027-12-31", Ty::Opt),
        f("member_of", "加入的群組（逗號分隔）", Ty::Csv),
    ],
);
const ALTER_ROLE: Op = op(
    "alter_role",
    "修改屬性",
    &[
        f("login", "可登入", Ty::Tri),
        f("superuser", "超級使用者", Ty::Tri),
        f("createdb", "可建立資料庫", Ty::Tri),
        f("createrole", "可建立角色", Ty::Tri),
        f("inherit", "繼承群組權限", Ty::Tri),
        f("replication", "可複寫", Ty::Tri),
        f("bypassrls", "略過資料列安全性", Ty::Tri),
        f("connection_limit", "連線上限（-1 不限）", Ty::Num),
        f("valid_until", "密碼有效期限，例如 2027-12-31 或 infinity", Ty::Opt),
    ],
);
const SET_PASSWORD: Op = op("set_password", "變更密碼", &[f("password", "新密碼", Ty::Secret)]);
const GRANT_MEMBERSHIP: Op = op(
    "grant_membership",
    "加入群組",
    &[f("roles", "群組角色（逗號分隔）", Ty::Csv), f("admin", "可再授予他人（WITH ADMIN OPTION）", Ty::Bool)],
);
const REVOKE_MEMBERSHIP: Op = op("revoke_membership", "移出群組", &[f("roles", "群組角色（逗號分隔）", Ty::Csv)]);
const REASSIGN_OWNED: Op =
    op("reassign_owned", "轉移擁有的物件（此資料庫）", &[f("role", "接手的角色", Ty::Text)]);
const DROP_OWNED: Op = Op {
    action: "drop_owned",
    label: "清除擁有的物件與授權（此資料庫）",
    danger: true,
    fields: &[f("cascade", "連帶刪除依賴的物件（CASCADE）", Ty::Bool)],
};

const DROP: Op = Op {
    action: "drop",
    label: "刪除",
    danger: true,
    fields: &[f("cascade", "連帶刪除依賴它的物件（CASCADE）", Ty::Bool)],
};
const DROP_DATABASE: Op = Op {
    action: "drop",
    label: "刪除",
    danger: true,
    fields: &[f("force", "先中斷其他人的連線（FORCE）", Ty::Bool)],
};
const RENAME: Op = op("rename", "改名", &[f("name", "新名稱", Ty::Text)]);
const OWNER: Op = op("owner", "變更擁有者", &[f("role", "新擁有者角色", Ty::Text)]);
const SET_SCHEMA: Op = op("set_schema", "搬移 schema", &[f("schema", "目標 schema", Ty::Text)]);
const COMMENT: Op = op("comment", "註解", &[f("text", "註解（留空即清除）", Ty::OptArea)]);

const TABLESPACE: Field = m("tablespace", "表空間（留空為預設）", Ty::Opt);
pub const CREATE_DATABASE: Op = op(
    "create_database",
    "建立資料庫",
    &[
        NAME,
        f("owner", "擁有者（留空為自己）", Ty::Opt),
        m("template", "樣板資料庫（留空為 template1；換編碼或地區設定時填 template0）", Ty::Opt),
        m("encoding", "編碼，例如 UTF8", Ty::Opt),
        m("locale", "地區設定，例如 C 或 zh_TW.UTF-8", Ty::Opt),
        TABLESPACE,
        m("connection_limit", "連線上限（-1 不限）", Ty::Num),
    ],
);
const ALTER_DATABASE: Op = op(
    "alter_database",
    "修改屬性",
    &[
        f("connection_limit", "連線上限（-1 不限）", Ty::Num),
        f("allow_connections", "允許連入", Ty::Tri),
        f("is_template", "當成樣板", Ty::Tri),
    ],
);
const SET_CONFIG: Op = op(
    "set_config",
    "設定參數",
    &[f("name", "參數名稱，例如 work_mem", Ty::Text), f("value", "值（留空還原成預設）", Ty::Opt)],
);
const SET_STORAGE: Op = op(
    "set_storage",
    "儲存參數",
    &[f("options", "每行一個 名稱=值，例如 fillfactor=90；值留空還原成預設", Ty::Lines)],
);
const SET_TABLESPACE: Op =
    op("set_tablespace", "搬到別的表空間", &[f("tablespace", "目標表空間（搬移時會鎖住）", Ty::Text)]);
const SET_LOGGED: Op =
    op("set_logged", "寫入記錄方式", &[f("logged", "寫入 WAL（不勾為 UNLOGGED，當機後資料會清空）", Ty::Bool)]);
const INHERIT: Op = op(
    "inherit",
    "繼承",
    &[f("table", "上層資料表 schema.名稱", Ty::Text), f("remove", "改為解除繼承", Ty::Bool)],
);
const SECURITY_LABEL: Op = op(
    "security_label",
    "安全標籤",
    &[
        f("provider", "提供者，例如 selinux（伺服器要先載入對應模組）", Ty::Text),
        f("label", "標籤（留空即移除）", Ty::Opt),
    ],
);

const IDENTITY: &[(&str, &str)] = &[("", "沒有"), ("by_default", "自動編號，可自己指定"), ("always", "一律自動編號")];
const ADD_COLUMN: Op = op(
    "add_column",
    "新增欄位",
    &[
        NAME,
        f("type_name", "型別", Ty::Text),
        f("not_null", "不可為空（NOT NULL）", Ty::Bool),
        f("default", "預設值運算式，例如 now()", Ty::Opt),
        m("identity", "自動編號", Ty::Pick(IDENTITY)),
        m("generated", "計算欄位的運算式，例如 price * quantity", Ty::Opt),
        m("collation", "定序", Ty::Opt),
    ],
);
const COLUMN: Field = f("column", "欄位", Ty::Text);
const ALTER_COLUMN: Op = op(
    "alter_column",
    "修改欄位",
    &[
        COLUMN,
        f("type_name", "新型別（留空不變）", Ty::Opt),
        f("using", "轉換運算式，例如 price::integer（換型別時）", Ty::Opt),
        f("not_null", "不可為空（NOT NULL）", Ty::Tri),
        f("default", "新的預設值運算式（留空不變）", Ty::Opt),
        f("drop_default", "清除預設值", Ty::Bool),
        m(
            "identity",
            "自動編號",
            Ty::Pick(&[
                ("", "不變"),
                ("by_default", "自動編號，可自己指定"),
                ("always", "一律自動編號"),
                ("drop", "取消自動編號"),
            ]),
        ),
        m("statistics", "統計取樣目標（-1 為預設）", Ty::Num),
        m(
            "storage",
            "大型內容的存放方式",
            Ty::Pick(&[
                ("", "不變"),
                ("plain", "PLAIN：不壓縮不搬移"),
                ("extended", "EXTENDED：先壓縮再搬移"),
                ("external", "EXTERNAL：搬移不壓縮"),
                ("main", "MAIN：壓縮，盡量不搬移"),
            ]),
        ),
        m(
            "compression",
            "壓縮方式（可變長度的型別，之後寫入的資料才套用）",
            Ty::Pick(&[
                ("", "不變"),
                ("default", "跟著伺服器設定"),
                ("pglz", "pglz"),
                ("lz4", "lz4：較快，伺服器編譯時要支援"),
            ]),
        ),
        m("options", "每行一個 名稱=值：n_distinct（不同值數量）、n_distinct_inherited；值留空還原成預設", Ty::Lines),
    ],
);
const RENAME_COLUMN: Op = op("rename_column", "欄位改名", &[COLUMN, f("name", "新名稱", Ty::Text)]);
const COMMENT_COLUMN: Op = op("comment_column", "欄位註解", &[COLUMN, f("text", "註解（留空即清除）", Ty::OptArea)]);
const DROP_COLUMN: Op = Op {
    action: "drop_column",
    label: "刪除欄位",
    danger: true,
    fields: &[COLUMN, f("cascade", "連帶刪除依賴它的物件（CASCADE）", Ty::Bool)],
};
const CREATE_INDEX: Op = op(
    "create_index",
    "建立索引",
    &[
        NAME,
        f("columns", "欄位或運算式，例如 lower(email), created_at DESC", Ty::Text),
        f("method", "索引方法", Ty::Pick(INDEX_METHODS)),
        f("unique", "唯一（UNIQUE）", Ty::Bool),
        f("concurrently", "不鎖表建立（CONCURRENTLY）", Ty::Bool),
        m("include", "附帶欄位（逗號分隔，只存放不排序）", Ty::Csv),
        m("condition", "只索引符合條件的列，例如 deleted_at IS NULL", Ty::OptArea),
        m("fillfactor", "填充率（10 到 100）", Ty::Num),
        TABLESPACE,
    ],
);
const INDEX_METHODS: &[(&str, &str)] =
    &[("btree", "btree"), ("hash", "hash"), ("gist", "gist"), ("gin", "gin"), ("brin", "brin"), ("spgist", "spgist")];
pub const CREATE_VIEW: Op = op(
    "create_view",
    "建立檢視",
    &[
        NAME,
        f("query", "查詢（SELECT …）", Ty::Area),
        f("replace", "同名檢視已存在時取代（OR REPLACE）", Ty::Bool),
        m("security_invoker", "用查詢者的權限讀取底層資料表", Ty::Bool),
        m("security_barrier", "安全屏障：先套用檢視的條件，再執行使用者的函式", Ty::Bool),
        m(
            "check_option",
            "透過檢視寫入時檢查條件",
            Ty::Pick(&[("", "不檢查"), ("local", "只檢查這個檢視"), ("cascaded", "連同底層檢視一起檢查")]),
        ),
    ],
);
const PARALLEL: &[(&str, &str)] = &[
    ("", "預設（UNSAFE）"),
    ("safe", "SAFE：可平行"),
    ("restricted", "RESTRICTED：只在主程序"),
    ("unsafe", "UNSAFE：不可平行"),
];
const ALTER_FUNCTION: Op = op(
    "alter_function",
    "修改屬性",
    &[
        f(
            "volatility",
            "穩定性",
            Ty::Pick(&[("", "不變"), ("volatile", "VOLATILE"), ("stable", "STABLE"), ("immutable", "IMMUTABLE")]),
        ),
        f("strict", "參數有空值就直接回傳空值（STRICT）", Ty::Tri),
        f("security_definer", "以擁有者權限執行（SECURITY DEFINER）", Ty::Tri),
        f(
            "parallel",
            "平行執行",
            Ty::Pick(&[
                ("", "不變"),
                ("safe", "SAFE：可平行"),
                ("restricted", "RESTRICTED：只在主程序"),
                ("unsafe", "UNSAFE：不可平行"),
            ]),
        ),
        m("leakproof", "不洩漏參數內容（LEAKPROOF）", Ty::Tri),
        m("cost", "估計的執行成本", Ty::Num),
        m("rows", "估計的回傳列數（回傳多列的函式）", Ty::Num),
    ],
);
const CREATE_AGGREGATE: Op = op(
    "create_aggregate",
    "建立彙總函式",
    &[
        NAME,
        f("arguments", "參數型別，例如 numeric；不收參數填 *", Ty::Text),
        f("sfunc", "狀態轉換函式", Ty::Text),
        f("stype", "狀態型別", Ty::Text),
        f("initcond", "初始值", Ty::Opt),
        f("finalfunc", "最終計算函式", Ty::Opt),
        m("combinefunc", "合併函式（平行彙總用）", Ty::Opt),
        m("sortop", "排序運算子，例如 >（類似 max 的彙總）", Ty::Opt),
        m("parallel", "平行執行", Ty::Pick(PARALLEL)),
    ],
);
const CREATE_OPERATOR: Op = op(
    "create_operator",
    "建立運算子",
    &[
        f("name", "符號，例如 ===", Ty::Text),
        f("function", "實際執行的函式", Ty::Text),
        f("left", "左邊型別（留空為前置運算子）", Ty::Opt),
        f("right", "右邊型別", Ty::Text),
        m("commutator", "交換左右後等價的運算子", Ty::Opt),
        m("negator", "結果相反的運算子", Ty::Opt),
        m("restrict", "條件選擇率函式，例如 eqsel", Ty::Opt),
        m("join", "合併選擇率函式，例如 eqjoinsel", Ty::Opt),
        m("hashes", "可用於雜湊合併（HASHES）", Ty::Bool),
        m("merges", "可用於排序合併（MERGES）", Ty::Bool),
    ],
);
const CREATE_BASE_TYPE: Op = op(
    "create_base_type",
    "建立基本型別",
    &[
        NAME,
        f("input", "輸入函式（和輸出函式都留空就先建殼型別）", Ty::Opt),
        f("output", "輸出函式", Ty::Opt),
        f("like", "沿用這個型別的長度與對齊", Ty::Opt),
        m("length", "長度（位元組，-1 為變動長度）", Ty::Num),
        m("receive", "二進位接收函式", Ty::Opt),
        m("send", "二進位傳送函式", Ty::Opt),
    ],
);

const CREATE_SEQUENCE: Op = op(
    "create_sequence",
    "建立序列",
    &[
        NAME,
        f(
            "data_type",
            "型別",
            Ty::Pick(&[("", "預設 bigint"), ("smallint", "smallint"), ("integer", "integer"), ("bigint", "bigint")]),
        ),
        f("start", "起始值", Ty::Num),
        f("increment", "遞增量", Ty::Num),
        f("min", "最小值", Ty::Num),
        f("max", "最大值", Ty::Num),
        f("cache", "快取數", Ty::Num),
        f("cycle", "到上限後循環（CYCLE）", Ty::Bool),
    ],
);
const CREATE_ENUM: Op = op("create_enum", "建立列舉型別", &[NAME, f("labels", "列舉值（每行一個）", Ty::Lines)]);
const CREATE_COMPOSITE: Op =
    op("create_composite", "建立複合型別", &[NAME, f("attributes", "屬性（每行一個：名稱 型別）", Ty::Lines)]);
const CREATE_RANGE: Op = op("create_range", "建立範圍型別", &[NAME, f("subtype", "元素型別，例如 numeric", Ty::Text)]);
const CREATE_DOMAIN: Op = op(
    "create_domain",
    "建立 Domain",
    &[
        NAME,
        f("base_type", "基底型別，例如 text", Ty::Text),
        f("default", "預設值運算式", Ty::Opt),
        f("not_null", "不可為空（NOT NULL）", Ty::Bool),
        f("check", "檢查條件，例如 VALUE <> ''", Ty::OptArea),
    ],
);
const CREATE_MATVIEW: Op = op(
    "create_matview",
    "建立具體化檢視",
    &[NAME, f("query", "查詢（SELECT …）", Ty::Area), f("no_data", "先不填入資料（WITH NO DATA）", Ty::Bool)],
);
const CREATE_COLLATION: Op = op(
    "create_collation",
    "建立定序",
    &[
        NAME,
        f("provider", "提供者", Ty::Pick(&[("icu", "icu"), ("libc", "libc")])),
        f("locale", "地區設定，例如 zh-Hant-TW", Ty::Text),
        f("nondeterministic", "非確定性比對（可忽略大小寫）", Ty::Bool),
    ],
);

const CREATE_PARTITION: Op = op(
    "create_partition",
    "新增分割區",
    &[NAME, f("bound", "分割範圍，例如 FOR VALUES FROM ('2026-01-01') TO ('2027-01-01') 或 DEFAULT", Ty::Text)],
);
const ATTACH_PARTITION: Op = op(
    "attach_partition",
    "掛上分割區",
    &[f("table", "要掛上的資料表（schema.名稱）", Ty::Text), f("bound", "分割範圍", Ty::Text)],
);
const DETACH_PARTITION: Op = Op { action: "detach_partition", label: "從分割表卸離", danger: true, fields: &[] };
const REFERENCE_ACTIONS: &[(&str, &str)] = &[
    ("", "預設"),
    ("no_action", "NO ACTION"),
    ("restrict", "RESTRICT"),
    ("cascade", "CASCADE"),
    ("set_null", "SET NULL"),
    ("set_default", "SET DEFAULT"),
];
const ADD_CONSTRAINT: Op = op(
    "add_constraint",
    "新增約束",
    &[
        NAME,
        f(
            "constraint_type",
            "種類",
            Ty::Pick(&[
                ("check", "檢查"),
                ("unique", "唯一"),
                ("primary_key", "主鍵"),
                ("foreign_key", "外鍵"),
                ("exclude", "排除"),
            ]),
        ),
        f("columns", "欄位（逗號分隔；唯一、主鍵、外鍵用）", Ty::Csv),
        f("expression", "檢查條件；排除約束填「欄位 WITH 運算子」，例如 room WITH =, during WITH &&", Ty::OptArea),
        f("ref_table", "參照資料表 schema.名稱（外鍵用）", Ty::Opt),
        f("ref_columns", "參照欄位（逗號分隔，留空用主鍵）", Ty::Csv),
        f(
            "on_delete",
            "參照列刪除時（外鍵用）",
            Ty::Pick(REFERENCE_ACTIONS),
        ),
        m("on_update", "參照列的鍵修改時（外鍵用）", Ty::Pick(REFERENCE_ACTIONS)),
        m("method", "索引方法（排除用，預設 gist）", Ty::Opt),
        m("condition", "只對符合條件的列生效（排除用）", Ty::Opt),
        m("not_valid", "不檢查既有資料（NOT VALID）", Ty::Bool),
        m("deferrable", "可延後到提交時檢查（DEFERRABLE）", Ty::Bool),
        m("initially_deferred", "預設就延後檢查（INITIALLY DEFERRED）", Ty::Bool),
    ],
);
const CREATE_RULE: Op = op(
    "create_rule",
    "建立規則",
    &[
        NAME,
        f(
            "event",
            "事件",
            Ty::Pick(&[("insert", "INSERT"), ("update", "UPDATE"), ("delete", "DELETE"), ("select", "SELECT")]),
        ),
        f("condition", "條件（WHERE 後面的部分）", Ty::OptArea),
        f("instead", "取代原本的動作（INSTEAD）", Ty::Bool),
        f("command", "要執行的語句，或 NOTHING", Ty::Area),
    ],
);
const CREATE_STATISTICS: Op = op(
    "create_statistics",
    "建立擴充統計",
    &[
        NAME,
        f("kinds", "統計種類（ndistinct, dependencies, mcv；留空全部）", Ty::Csv),
        f("columns", "欄位（至少兩個，逗號分隔）", Ty::Csv),
    ],
);

const ALTER_SEQUENCE: Op = op(
    "alter_sequence",
    "修改序列",
    &[
        f("increment", "遞增量", Ty::Num),
        f("min", "最小值", Ty::Num),
        f("max", "最大值", Ty::Num),
        f("cache", "快取數", Ty::Num),
        f("restart", "從這個值重新開始", Ty::Num),
        f("cycle", "循環", Ty::Tri),
    ],
);
const ADD_ENUM_VALUE: Op = op(
    "add_enum_value",
    "新增列舉值",
    &[f("label", "列舉值", Ty::Text), f("before", "放在這個值前面（留空放最後）", Ty::Opt)],
);
const RENAME_ENUM_VALUE: Op =
    op("rename_enum_value", "改列舉值名稱", &[f("from", "原本的值", Ty::Text), f("to", "新的值", Ty::Text)]);
const ADD_ATTRIBUTE: Op = op("add_attribute", "新增複合型別屬性", &[NAME, f("type_name", "型別", Ty::Text)]);
const DROP_ATTRIBUTE: Op = Op {
    action: "drop_attribute",
    label: "刪除複合型別屬性",
    danger: true,
    fields: &[f("name", "屬性名稱", Ty::Text)],
};
const DOMAIN_DEFAULT: Op = op("domain_default", "設定預設值", &[f("default", "預設值運算式（留空即移除）", Ty::Opt)]);
const DOMAIN_NOT_NULL: Op = op("domain_not_null", "設定不可為空", &[f("not_null", "不可為空（NOT NULL）", Ty::Bool)]);
const ADD_DOMAIN_CHECK: Op =
    op("add_domain_check", "新增檢查條件", &[NAME, f("expression", "檢查條件，例如 VALUE > 0", Ty::Area)]);
const DROP_DOMAIN_CONSTRAINT: Op =
    Op {
        action: "drop_constraint", label: "刪除檢查條件", danger: true, fields: &[f("name", "條件名稱", Ty::Text)]
    };
const VALIDATE: Op = op("validate_constraint", "驗證既有資料（VALIDATE）", &[]);
const UPDATE_EXTENSION: Op = op("update_extension", "升級版本", &[f("version", "目標版本（留空為最新）", Ty::Opt)]);
const REFRESH: Op = op(
    "refresh",
    "重新整理資料",
    &[
        f("concurrently", "不鎖讀取（CONCURRENTLY，需要唯一索引）", Ty::Bool),
        f("no_data", "清空資料（WITH NO DATA）", Ty::Bool),
    ],
);

const CREATE_EXTENSION: Op = op(
    "create_extension",
    "安裝擴充套件",
    &[
        NAME,
        f("schema", "安裝到 schema", Ty::Opt),
        f("version", "版本（留空為預設）", Ty::Opt),
        f("cascade", "一併安裝相依的擴充套件（CASCADE）", Ty::Bool),
    ],
);
const CREATE_CAST: Op = op(
    "create_cast",
    "建立轉型",
    &[
        f("source", "來源型別", Ty::Text),
        f("target", "目標型別", Ty::Text),
        f("method", "轉換方式", Ty::Pick(&[("function", "用函式"), ("binary", "二進位相容"), ("inout", "經文字轉換")])),
        f("function", "函式，例如 my_cast(text)（用函式時）", Ty::Opt),
        f(
            "context",
            "使用時機",
            Ty::Pick(&[("explicit", "只在明確轉型時"), ("assignment", "指派時"), ("implicit", "自動")]),
        ),
    ],
);
const CREATE_TABLESPACE: Op = op(
    "create_tablespace",
    "建立表空間",
    &[NAME, f("location", "伺服器上的目錄絕對路徑", Ty::Text), f("owner", "擁有者（留空為自己）", Ty::Opt)],
);

pub const CREATE_FUNCTION: Op = op(
    "create_function",
    "建立函式",
    &[
        NAME,
        f("arguments", "參數，例如 a integer, b text", Ty::Text),
        f("returns", "回傳型別，例如 integer、SETOF text、TABLE(id int)", Ty::Text),
        f("language", "語言", Ty::Pick(&[("plpgsql", "plpgsql"), ("sql", "sql")])),
        f(
            "volatility",
            "穩定性",
            Ty::Pick(&[("", "VOLATILE（預設）"), ("stable", "STABLE"), ("immutable", "IMMUTABLE")]),
        ),
        f("security_definer", "以擁有者權限執行（SECURITY DEFINER）", Ty::Bool),
        f("body", "本體", Ty::Area),
    ],
);
const CREATE_PROCEDURE: Op = op(
    "create_procedure",
    "建立程序",
    &[
        NAME,
        f("arguments", "參數，例如 a integer", Ty::Text),
        f("language", "語言", Ty::Pick(&[("plpgsql", "plpgsql"), ("sql", "sql")])),
        f("body", "本體", Ty::Area),
    ],
);
const CREATE_TRIGGER_FUNCTION: Op = op(
    "create_trigger_function",
    "建立觸發函式",
    &[
        NAME,
        f("for_event", "給事件觸發器用（回傳 event_trigger）", Ty::Bool),
        f("body", "plpgsql 本體，例如 BEGIN NEW.updated_at := now(); RETURN NEW; END", Ty::Area),
    ],
);
const CREATE_TRIGGER: Op = op(
    "create_trigger",
    "建立觸發器",
    &[
        NAME,
        f(
            "timing",
            "時機",
            Ty::Pick(&[("before", "BEFORE"), ("after", "AFTER"), ("instead_of", "INSTEAD OF（檢視用）")]),
        ),
        f("events", "事件（insert, update, delete, truncate 逗號分隔）", Ty::Csv),
        f("for_each_row", "每一列觸發（不勾為每個語句）", Ty::Bool),
        f("condition", "條件（WHEN 括號內）", Ty::OptArea),
        f("function", "觸發函式 schema.名稱", Ty::Text),
    ],
);
const ENABLE_TRIGGER: Op = op("enable_trigger", "啟用或停用", &[f("enabled", "啟用（不勾即停用）", Ty::Bool)]);
const CREATE_EVENT_TRIGGER: Op = op(
    "create_event_trigger",
    "建立事件觸發器",
    &[
        NAME,
        f(
            "event",
            "事件",
            Ty::Pick(&[
                ("ddl_command_start", "ddl_command_start"),
                ("ddl_command_end", "ddl_command_end"),
                ("sql_drop", "sql_drop"),
                ("table_rewrite", "table_rewrite"),
            ]),
        ),
        f("tags", "只在這些指令觸發（逗號分隔，例如 CREATE TABLE；留空全部）", Ty::Csv),
        f("function", "事件觸發函式 schema.名稱", Ty::Text),
    ],
);
const ENABLE_EVENT_TRIGGER: Op =
    op("enable_event_trigger", "啟用或停用", &[f("enabled", "啟用（不勾即停用）", Ty::Bool)]);
const CREATE_LANGUAGE: Op = op(
    "create_language",
    "建立程序語言",
    &[
        NAME,
        f("trusted", "可信任（一般使用者可用）", Ty::Bool),
        f("handler", "處理函式", Ty::Text),
        f("inline", "匿名區塊函式", Ty::Opt),
        f("validator", "檢查函式", Ty::Opt),
    ],
);

const CREATE_POLICY: Op = op(
    "create_policy",
    "建立原則",
    &[
        NAME,
        f(
            "command",
            "適用指令",
            Ty::Pick(&[
                ("all", "ALL"),
                ("select", "SELECT"),
                ("insert", "INSERT"),
                ("update", "UPDATE"),
                ("delete", "DELETE"),
            ]),
        ),
        f("permissive", "寬鬆型（不勾為限制型，須同時符合）", Ty::Bool),
        f("roles", "套用角色（逗號分隔，留空為 PUBLIC）", Ty::Csv),
        f("using", "USING：可看到或可改的列，例如 owner = current_user", Ty::OptArea),
        f("with_check", "WITH CHECK：寫入的新列必須符合", Ty::OptArea),
    ],
);
const ROW_SECURITY: Op = op(
    "row_security",
    "列層級安全",
    &[f("enabled", "開啟列層級安全", Ty::Bool), f("force", "連擁有者也受原則限制（FORCE）", Ty::Bool)],
);
const CREATE_PUBLICATION: Op = op(
    "create_publication",
    "建立發布",
    &[
        NAME,
        f("all_tables", "發布全部資料表", Ty::Bool),
        f("tables", "資料表（schema.名稱，逗號分隔）", Ty::Csv),
        f("schemas", "整個 schema 的資料表（逗號分隔，PostgreSQL 15 起）", Ty::Csv),
        f("publish", "發布的變更（insert, update, delete, truncate；留空全部）", Ty::Csv),
        f("via_root", "分割表的變更以最上層資料表的名義發布", Ty::Bool),
    ],
);
const PUBLICATION_ADD: Op = op(
    "publication_add_table",
    "加入資料表",
    &[
        f("table", "資料表 schema.名稱", Ty::Text),
        f("columns", "只發布這些欄位（逗號分隔，留空全部，PostgreSQL 15 起）", Ty::Csv),
        f("filter", "只發布符合條件的列，例如 amount > 100；只能用內建型別（PostgreSQL 15 起）", Ty::OptArea),
    ],
);
const PUBLICATION_SCHEMA: Op = op(
    "publication_schema",
    "加入或移除 schema",
    &[f("schema", "schema 名稱（PostgreSQL 15 起）", Ty::Text), f("remove", "改成移除", Ty::Bool)],
);
const PUBLICATION_OPTIONS: Op = op(
    "publication_options",
    "發布選項",
    &[
        f("publish", "發布的變更（insert, update, delete, truncate；留空不變）", Ty::Csv),
        f("via_root", "分割表的變更以最上層資料表的名義發布", Ty::Tri),
    ],
);
const PUBLICATION_DROP: Op = Op {
    action: "publication_drop_table",
    label: "移除資料表",
    danger: true,
    fields: &[f("table", "資料表 schema.名稱", Ty::Text)],
};
const CREATE_SUBSCRIPTION: Op = op(
    "create_subscription",
    "建立訂閱",
    &[
        NAME,
        f("conninfo", "來源連線字串，例如 host=10.0.0.5 dbname=shop user=repl password=…", Ty::Text),
        f("publications", "來源的發布名稱（逗號分隔）", Ty::Csv),
        f("connect", "立即連線、建立複寫槽並開始同步", Ty::Bool),
    ],
);
const ENABLE_SUBSCRIPTION: Op =
    op("enable_subscription", "啟用或停用", &[f("enabled", "啟用（不勾即停用）", Ty::Bool)]);
const REFRESH_SUBSCRIPTION: Op = op("refresh_subscription", "重新讀取來源資料表清單", &[]);
const DETACH_SLOT: Op = Op { action: "detach_slot", label: "解除複寫槽", danger: true, fields: &[] };

const OPTIONS_HINT: &str = "選項（每行一個 名稱=值）";
const CREATE_FDW: Op = op(
    "create_fdw",
    "建立外部資料包裝器",
    &[
        NAME,
        f("handler", "處理函式", Ty::Opt),
        f("validator", "檢查函式", Ty::Opt),
        f("options", OPTIONS_HINT, Ty::Lines),
    ],
);
const CREATE_SERVER: Op = op(
    "create_server",
    "建立外部伺服器",
    &[
        NAME,
        f("fdw", "外部資料包裝器，例如 postgres_fdw", Ty::Text),
        f("server_type", "類型", Ty::Opt),
        f("version", "版本", Ty::Opt),
        f("options", "選項（每行一個 名稱=值，例如 host=10.0.0.5、dbname=shop、port=5432）", Ty::Lines),
    ],
);
const CREATE_USER_MAPPING: Op = op(
    "create_user_mapping",
    "建立使用者對應",
    &[
        f("role", "本機角色、PUBLIC 或 CURRENT_USER", Ty::Text),
        f("options", "選項（每行一個 名稱=值，例如 user=remote、password=…）", Ty::Lines),
    ],
);
const IMPORT_FOREIGN_SCHEMA: Op = op(
    "import_foreign_schema",
    "匯入外部 schema",
    &[
        f("remote_schema", "來源 schema", Ty::Text),
        f("local_schema", "匯入到本機 schema", Ty::Text),
        f("limit_to", "只匯入這些資料表（逗號分隔，留空全部）", Ty::Csv),
    ],
);
const CREATE_FOREIGN_TABLE: Op = op(
    "create_foreign_table",
    "建立外部資料表",
    &[
        NAME,
        f("server", "外部伺服器", Ty::Text),
        f("columns", "欄位（每行一個：名稱 型別）", Ty::Lines),
        f("options", "選項（每行一個 名稱=值，例如 schema_name=public、table_name=orders）", Ty::Lines),
    ],
);
const SET_OPTIONS: Op =
    op("set_options", "修改選項", &[f("options", "選項（每行一個 名稱=值；值留空代表移除）", Ty::Lines)]);

const CREATE_TS_CONFIG: Op = op(
    "create_ts_config",
    "建立全文檢索設定",
    &[
        NAME,
        f("copy_from", "複製自設定，例如 english（與解析器擇一）", Ty::Opt),
        f("parser", "解析器，例如 default", Ty::Opt),
    ],
);
const CREATE_TS_DICTIONARY: Op = op(
    "create_ts_dictionary",
    "建立全文檢索字典",
    &[
        NAME,
        f("template", "樣板，例如 simple、snowball", Ty::Text),
        f("options", "選項（每行一個 名稱=值，例如 stopwords=english）", Ty::Lines),
    ],
);
const CREATE_TS_PARSER: Op = op(
    "create_ts_parser",
    "建立全文檢索解析器",
    &[
        NAME,
        f("start", "START 函式", Ty::Text),
        f("gettoken", "GETTOKEN 函式", Ty::Text),
        f("end", "END 函式", Ty::Text),
        f("lextypes", "LEXTYPES 函式", Ty::Text),
        f("headline", "HEADLINE 函式", Ty::Opt),
    ],
);
const CREATE_TS_TEMPLATE: Op = op(
    "create_ts_template",
    "建立全文檢索樣板",
    &[NAME, f("init", "INIT 函式", Ty::Opt), f("lexize", "LEXIZE 函式", Ty::Text)],
);
const TS_MAPPING: Op = op(
    "ts_mapping",
    "詞元對應",
    &[
        f("mode", "動作", Ty::Pick(&[("add", "新增"), ("alter", "取代"), ("drop", "移除")])),
        f("token_types", "詞元類型（逗號分隔，例如 asciiword, word）", Ty::Csv),
        f("dictionaries", "依序使用的字典（逗號分隔）", Ty::Csv),
    ],
);

const VACUUM: Op = op(
    "vacuum",
    "VACUUM 清理",
    &[
        f("analyze", "同時更新統計（ANALYZE）", Ty::Bool),
        f("full", "完全重寫並歸還空間（FULL，會鎖表）", Ty::Bool),
        f("freeze", "凍結交易編號（FREEZE）", Ty::Bool),
        VERBOSE,
    ],
);
const VERBOSE: Field = f("verbose", "輸出進度訊息（VERBOSE）", Ty::Bool);
const ANALYZE: Op = op("analyze", "ANALYZE 更新統計", &[VERBOSE]);
const REINDEX: Op =
    op("reindex", "REINDEX 重建索引", &[f("concurrently", "不鎖寫入（CONCURRENTLY，較慢）", Ty::Bool), VERBOSE]);
const CLUSTER: Op = op("cluster", "CLUSTER 依索引重排", &[f("index", "索引名稱（留空沿用上次的叢集索引）", Ty::Opt)]);
const TRUNCATE: Op = Op {
    action: "truncate",
    label: "TRUNCATE 清空資料",
    danger: true,
    fields: &[
        f("restart_identity", "序號從頭開始（RESTART IDENTITY）", Ty::Bool),
        f("cascade", "連帶清空參照它的資料表（CASCADE）", Ty::Bool),
    ],
};
const RESET_STATS: Op = op("reset_stats", "重設統計計數", &[]);

/// 維護操作
fn maintenance_for(kind: &str) -> Vec<&'static Op> {
    match kind {
        "table" => vec![&VACUUM, &ANALYZE, &REINDEX, &CLUSTER, &TRUNCATE, &RESET_STATS],
        "matview" => vec![&VACUUM, &ANALYZE, &REINDEX, &CLUSTER, &RESET_STATS],
        "index" => vec![&REINDEX, &RESET_STATS],
        "schema" => vec![&REINDEX],
        "database" => vec![&VACUUM, &ANALYZE, &REINDEX],
        "foreign_table" => vec![&ANALYZE],
        "function" => vec![&RESET_STATS],
        _ => vec![],
    }
}

/// 欄位操作
fn columns_for(kind: &str) -> Vec<&'static Op> {
    match kind {
        "table" | "foreign_table" => vec![&ADD_COLUMN, &ALTER_COLUMN, &RENAME_COLUMN, &COMMENT_COLUMN, &DROP_COLUMN],
        "view" | "matview" => vec![&RENAME_COLUMN, &COMMENT_COLUMN],
        _ => vec![],
    }
}

/// 少用的設定
fn advanced_for(kind: &str) -> Vec<&'static Op> {
    let mut list = match kind {
        "database" => vec![&SET_CONFIG, &SET_TABLESPACE],
        "role" => vec![&SET_CONFIG],
        "function" => vec![&SET_CONFIG],
        "table" => vec![&SET_STORAGE, &SET_TABLESPACE, &SET_LOGGED, &INHERIT],
        "matview" | "index" => vec![&SET_STORAGE, &SET_TABLESPACE],
        "view" | "tablespace" => vec![&SET_STORAGE],
        "foreign_table" => vec![&INHERIT],
        "sequence" => vec![&SET_LOGGED],
        _ => vec![],
    };
    if matches!(
        kind,
        "database" | "schema" | "table" | "view" | "matview" | "foreign_table" | "sequence" | "function" | "aggregate"
            | "type" | "domain" | "role" | "tablespace" | "language" | "event_trigger" | "publication" | "subscription"
    ) {
        list.push(&SECURITY_LABEL);
    }
    list
}

/// 物件種類可做的操作；第一組是建立，第二組是修改與通用操作
fn ops_for(kind: &str) -> (Vec<&'static Op>, Vec<&'static Op>) {
    let owner = matches!(
        kind,
        "table"
            | "view"
            | "matview"
            | "sequence"
            | "function"
            | "aggregate"
            | "operator"
            | "database"
            | "schema"
            | "type"
            | "domain"
            | "collation"
            | "statistics"
            | "tablespace"
            | "event_trigger"
            | "language"
            | "publication"
            | "subscription"
            | "fdw"
            | "foreign_server"
            | "foreign_table"
            | "ts_config"
            | "ts_dictionary"
    );
    let set_schema = matches!(
        kind,
        "table"
            | "view"
            | "matview"
            | "sequence"
            | "function"
            | "aggregate"
            | "operator"
            | "type"
            | "domain"
            | "collation"
            | "statistics"
            | "extension"
            | "foreign_table"
            | "ts_config"
            | "ts_dictionary"
            | "ts_parser"
            | "ts_template"
    );
    let rename = !matches!(kind, "extension" | "cast" | "operator" | "user_mapping");
    let (create, own): (Vec<&'static Op>, Vec<&'static Op>) = match kind {
        "database" => (
            vec![
                &CREATE_DATABASE,
                &CREATE_EXTENSION,
                &CREATE_CAST,
                &CREATE_TABLESPACE,
                &CREATE_EVENT_TRIGGER,
                &CREATE_LANGUAGE,
                &CREATE_PUBLICATION,
                &CREATE_SUBSCRIPTION,
                &CREATE_FDW,
                &CREATE_SERVER,
                &CREATE_ROLE,
            ],
            vec![&ALTER_DATABASE],
        ),
        "role" => (
            vec![&CREATE_ROLE],
            vec![&ALTER_ROLE, &SET_PASSWORD, &GRANT_MEMBERSHIP, &REVOKE_MEMBERSHIP, &REASSIGN_OWNED, &DROP_OWNED],
        ),
        "schema" => (
            vec![
                &CREATE_VIEW,
                &CREATE_SEQUENCE,
                &CREATE_ENUM,
                &CREATE_COMPOSITE,
                &CREATE_RANGE,
                &CREATE_BASE_TYPE,
                &CREATE_DOMAIN,
                &CREATE_MATVIEW,
                &CREATE_COLLATION,
                &CREATE_FUNCTION,
                &CREATE_PROCEDURE,
                &CREATE_TRIGGER_FUNCTION,
                &CREATE_AGGREGATE,
                &CREATE_OPERATOR,
                &CREATE_FOREIGN_TABLE,
                &CREATE_TS_CONFIG,
                &CREATE_TS_DICTIONARY,
                &CREATE_TS_PARSER,
                &CREATE_TS_TEMPLATE,
            ],
            vec![&GRANT_SCHEMA, &DEFAULT_PRIVILEGES],
        ),
        "table" => (
            vec![
                &CREATE_INDEX,
                &ADD_CONSTRAINT,
                &CREATE_TRIGGER,
                &CREATE_POLICY,
                &ROW_SECURITY,
                &CREATE_RULE,
                &CREATE_STATISTICS,
                &CREATE_PARTITION,
                &ATTACH_PARTITION,
            ],
            vec![&DETACH_PARTITION],
        ),
        "view" => (vec![&CREATE_TRIGGER], vec![]),
        "trigger" => (vec![], vec![&ENABLE_TRIGGER]),
        "foreign_server" => (vec![&CREATE_USER_MAPPING, &IMPORT_FOREIGN_SCHEMA], vec![&SET_OPTIONS]),
        "fdw" | "user_mapping" | "foreign_table" | "ts_dictionary" => (vec![], vec![&SET_OPTIONS]),
        "ts_config" => (vec![], vec![&TS_MAPPING]),
        "publication" => (vec![], vec![&PUBLICATION_ADD, &PUBLICATION_SCHEMA, &PUBLICATION_OPTIONS, &PUBLICATION_DROP]),
        "subscription" => (vec![], vec![&ENABLE_SUBSCRIPTION, &REFRESH_SUBSCRIPTION, &DETACH_SLOT]),
        "event_trigger" => (vec![], vec![&ENABLE_EVENT_TRIGGER]),
        "sequence" => (vec![], vec![&ALTER_SEQUENCE]),
        "type" => (vec![], vec![&ADD_ENUM_VALUE, &RENAME_ENUM_VALUE, &ADD_ATTRIBUTE, &DROP_ATTRIBUTE]),
        "domain" => (vec![], vec![&DOMAIN_DEFAULT, &DOMAIN_NOT_NULL, &ADD_DOMAIN_CHECK, &DROP_DOMAIN_CONSTRAINT]),
        "constraint" => (vec![], vec![&VALIDATE]),
        "extension" => (vec![], vec![&UPDATE_EXTENSION]),
        "matview" => (vec![&CREATE_INDEX], vec![&REFRESH]),
        "function" => (vec![], vec![&ALTER_FUNCTION]),
        _ => (vec![], vec![]),
    };
    let mut alter = own;
    if matches!(kind, "table" | "view" | "matview" | "foreign_table") {
        alter.push(&GRANT_COLUMNS);
    }
    if matches!(
        kind,
        "database" | "sequence" | "function" | "aggregate" | "type" | "domain" | "language" | "fdw" | "foreign_server"
            | "tablespace"
    ) {
        alter.push(&GRANT);
    }
    if rename {
        alter.push(&RENAME);
    }
    if owner {
        alter.push(&OWNER);
    }
    if set_schema {
        alter.push(&SET_SCHEMA);
    }
    if kind != "user_mapping" {
        alter.push(&COMMENT);
    }
    alter.push(if kind == "database" { &DROP_DATABASE } else { &DROP });
    (create, alter)
}

pub fn has_ops(kind: &str) -> bool {
    // 有操作的種類一定有註解或刪除
    let (create, alter) = ops_for(kind);
    !create.is_empty() || !alter.is_empty() || !maintenance_for(kind).is_empty()
}

fn field_error(field: &str, message: &str) -> ApiError {
    ApiError {
        code: "validation_failed".into(),
        message: t("欄位格式不正確").into(),
        fields: vec![FieldError { field: field.into(), message: message.into() }],
        ..ApiError::default()
    }
}

/// 把表單值組成操作的 JSON
fn action_json(op: &Op, values: &[RwSignal<String>]) -> Result<Value, ApiError> {
    let mut map = Map::new();
    map.insert("action".into(), Value::String(op.action.into()));
    for (field, value) in op.fields.iter().zip(values) {
        let text = value.get_untracked();
        let trimmed = text.trim();
        let json = match field.ty {
            Ty::Text | Ty::Area => Value::String(text.clone()),
            Ty::Opt | Ty::OptArea | Ty::Secret => {
                if trimmed.is_empty() {
                    Value::Null
                } else {
                    Value::String(text.clone())
                }
            }
            Ty::Num => {
                if trimmed.is_empty() {
                    Value::Null
                } else {
                    let number = trimmed.parse::<i64>().map_err(|_| field_error(field.key, t("必須是整數")))?;
                    Value::from(number)
                }
            }
            Ty::Bool => Value::Bool(text == "true"),
            Ty::Tri => match trimmed {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => Value::Null,
            },
            Ty::Pick(_) => {
                if trimmed.is_empty() {
                    Value::Null
                } else {
                    Value::String(trimmed.into())
                }
            }
            Ty::Lines => Value::Array(
                text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.into())).collect(),
            ),
            Ty::Csv => Value::Array(
                text.split(',').map(str::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.into())).collect(),
            ),
        };
        map.insert(field.key.into(), json);
    }
    Ok(Value::Object(map))
}

fn initial(ty: Ty) -> String {
    match ty {
        Ty::Pick(options) => options.first().map(|(value, _)| (*value).to_owned()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn input(field: &'static Field, value: RwSignal<String>) -> AnyView {
    // 型別與欄位名稱給候選清單，也可以自己打
    let list = match field.key {
        "type_name" | "stype" | "left" | "right" | "base_type" => Some("op-types"),
        "column" => Some("op-columns"),
        _ => None,
    };
    match field.ty {
        Ty::Bool => view! {
            <label class="check">
                <input
                    type="checkbox"
                    prop:checked=move || value.get() == "true"
                    on:change=move |e| value.set(if event_target_checked(&e) { "true".into() } else { String::new() })
                />
                {t(field.label)}
            </label>
        }
        .into_any(),
        Ty::Tri => view! {
            <label class="field">
                <span>{t(field.label)}</span>
                <select prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                    <option value="">{t("不變")}</option>
                    <option value="true">{t("是")}</option>
                    <option value="false">{t("否")}</option>
                </select>
            </label>
        }
        .into_any(),
        Ty::Pick(options) => view! {
            <label class="field">
                <span>{t(field.label)}</span>
                <select prop:value=move || value.get() on:change=move |e| value.set(event_target_value(&e))>
                    {options.iter().map(|(v, label)| view! { <option value=*v>{t(label)}</option> }).collect_view()}
                </select>
            </label>
        }
        .into_any(),
        Ty::Area | Ty::OptArea | Ty::Lines => view! {
            <label class="field wide">
                <span>{t(field.label)}</span>
                <textarea
                    class="mono"
                    rows="4"
                    prop:value=move || value.get()
                    on:input=move |e| value.set(event_target_value(&e))
                ></textarea>
            </label>
        }
        .into_any(),
        Ty::Secret => view! {
            <label class="field">
                <span>{t(field.label)}</span>
                <input
                    type="password"
                    autocomplete="new-password"
                    prop:value=move || value.get()
                    on:input=move |e| value.set(event_target_value(&e))
                />
            </label>
        }
        .into_any(),
        Ty::Text | Ty::Opt | Ty::Num | Ty::Csv => view! {
            <label class="field">
                <span>{t(field.label)}</span>
                <input
                    class="mono"
                    inputmode=if field.ty == Ty::Num { "numeric" } else { "text" }
                    list=list
                    prop:value=move || value.get()
                    on:input=move |e| value.set(event_target_value(&e))
                />
            </label>
        }
        .into_any(),
    }
}

/// 對資料庫本身做的操作；其餘在資料庫裡執行，不帶對象
const ON_DATABASE: [&str; 9] = [
    "alter_database",
    "set_config",
    "set_tablespace",
    "security_label",
    "grant_privileges",
    "rename",
    "owner",
    "comment",
    "drop",
];

/// 從別處帶過來的操作與欄位值，例如結構頁點了某個欄位的修改
#[derive(Clone, PartialEq)]
pub struct Jump {
    pub action: &'static str,
    pub column: Option<String>,
}

/// 一個操作的表單
#[component]
pub fn OpForm(
    op: &'static Op,
    #[prop(into)] object: Signal<ObjectRef>,
    /// 先填好的欄位名稱
    #[prop(optional_no_strip)]
    column: Option<String>,
    on_done: Callback<DdlApplied>,
) -> impl IntoView {
    let ws = expect_context::<Ws>();
    let start = |field: &Field| match &column {
        Some(name) if field.key == "column" => name.clone(),
        _ => initial(field.ty),
    };
    let values: Vec<RwSignal<String>> = op.fields.iter().map(|field| RwSignal::new(start(field))).collect();
    let values = StoredValue::new(values);
    let preview = RwSignal::new(None::<DdlPreview>);
    let error = RwSignal::new(None::<ApiError>);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(None::<DdlApplied>);
    let started = RwSignal::new(None::<JobInfo>);
    // 費時的維護操作改在背景執行，可到背景程序頁看輸出與終止
    let background = matches!(op.action, "vacuum" | "analyze" | "reindex" | "cluster");

    // 在資料庫裡建立東西要連到那個資料庫且不帶對象，改資料庫本身則從連線的資料庫下手
    let place = move || {
        object.with_untracked(|o| {
            if o.kind == "database" && !ON_DATABASE.contains(&op.action) {
                (o.name.clone(), Value::Null)
            } else {
                (o.db.clone(), serde_json::json!({ "kind": o.kind, "oid": o.oid }))
            }
        })
    };
    let url = move |step: &str| {
        let link = object.with_untracked(|o| o.link_id.clone());
        format!("/api/links/{}/db/{}/ddl/{step}", api::enc(&link), api::enc(&place().0))
    };

    let body = move || -> Result<Value, ApiError> {
        let action = values.with_value(|v| action_json(op, v))?;
        Ok(serde_json::json!({ "target": place().1, "action": action }))
    };
    let do_preview = move |_| {
        error.set(None);
        preview.set(None);
        done.set(None);
        let body = match body() {
            Ok(body) => body,
            Err(e) => return error.set(Some(e)),
        };
        busy.set(true);
        let url = url("preview");
        spawn_local(async move {
            match api::post::<_, DdlPreview>(&url, &body).await {
                Ok(found) => preview.set(Some(found)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    let do_apply = move |_| {
        error.set(None);
        let body = match body() {
            Ok(body) => body,
            Err(e) => return error.set(Some(e)),
        };
        busy.set(true);
        started.set(None);
        let url = url(if background { "job" } else { "apply" });
        let link_id = object.with_untracked(|o| o.link_id.clone());
        spawn_local(async move {
            if background {
                match api::post::<_, JobInfo>(&url, &body).await {
                    Ok(job) => {
                        preview.set(None);
                        started.set(Some(job));
                    }
                    Err(e) => error.set(Some(e)),
                }
                busy.set(false);
                return;
            }
            match api::post::<_, DdlApplied>(&url, &body).await {
                Ok(applied) => {
                    preview.set(None);
                    done.set(Some(applied.clone()));
                    ws.touch(&link_id);
                    let _ = on_done.try_run(applied);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let inputs = move |more: bool| {
        op.fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.more == more)
            .map(|(i, field)| input(field, values.with_value(|v| v[i])))
            .collect_view()
    };
    // 表單一改，舊的預覽就失效
    Effect::new(move |_| {
        values.with_value(|list| list.iter().for_each(|value| value.track()));
        preview.set(None);
    });

    view! {
        <div class="op-form">
            <div class="create-form">{inputs(false)}</div>
            {op.fields
                .iter()
                .any(|field| field.more)
                .then(|| {
                    view! {
                        <details class="advanced">
                            <summary>{t("更多選項")}</summary>
                            <div class="create-form">{inputs(true)}</div>
                        </details>
                    }
                })}
            <datalist id="op-types">{TYPES.iter().map(|name| view! { <option value=*name></option> }).collect_view()}</datalist>
            {op.fields.is_empty().then(|| view! { <p class="muted small">{t("這個操作不需要填寫欄位。")}</p> })}
            <ErrorBox error=error />
            <div class="actions">
                <button class="btn" data-tour="ops-preview" disabled=move || busy.get() on:click=do_preview>
                    {t("預覽語句")}
                </button>
            </div>
            {move || {
                preview
                    .get()
                    .map(|found| {
                        view! {
                            <p class="muted small">{server_text(&found.summary)}</p>
                            <pre class="code">{found.sql.clone()}</pre>
                            <div class="actions">
                                <button
                                    class=if op.danger { "btn danger" } else { "btn primary" }
                                    disabled=move || busy.get()
                                    on:click=do_apply
                                >
                                    {if background { t("確認並在背景執行") } else { t("確認並執行") }}
                                </button>
                            </div>
                        }
                    })
            }}
            {move || {
                done.get().map(|applied| view! { <p class="notice ok">{tf("✓ 已完成：{0}", &[&server_text(&applied.summary)])}</p> })
            }}
            {move || {
                started
                    .get()
                    .map(|job| {
                        view! {
                            <p class="notice ok">
                                {tf("已在背景執行：{0}。", &[&server_text(&job.title)])}
                                <a href="#" on:click=move |e| {
                                    e.prevent_default();
                                    crate::ctx::navigate("/jobs");
                                }>{t("到背景程序頁看輸出")}</a>
                            </p>
                        }
                    })
            }}
        </div>
    }
}

/// 物件分頁的「操作」子分頁
#[component]
pub fn OpsPanel(
    object: ObjectRef,
    /// 別處指定的操作
    jump: RwSignal<Option<Jump>>,
    /// 欄位名稱的候選清單
    columns: Signal<Vec<String>>,
    on_done: Callback<DdlApplied>,
) -> impl IntoView {
    let fields = columns_for(&object.kind);
    let advanced = advanced_for(&object.kind);
    let (create, alter) = ops_for(&object.kind);
    let maintain = maintenance_for(&object.kind);
    let all: Vec<&'static Op> =
        fields.iter().chain(&create).chain(&alter).chain(&maintain).chain(&advanced).copied().collect();
    // 危險的操作另成一組放最後，避免順手點到
    let split = |list: Vec<&'static Op>| list.into_iter().partition::<Vec<_>, _>(|op| !op.danger);
    let (fields, mut danger) = split(fields);
    let (create, risky) = split(create);
    danger.extend(risky);
    let (alter, risky) = split(alter);
    danger.extend(risky);
    let (maintain, risky) = split(maintain);
    danger.extend(risky);
    let first = all.iter().find(|op| !op.danger).or(all.first()).map(|op| op.action);
    // 正在看的操作與先填好的欄位名稱
    let chosen = RwSignal::new(first.map(|action| Jump { action, column: None }));
    Effect::new(move |_| {
        if let Some(wanted) = jump.get() {
            chosen.set(Some(wanted));
        }
    });
    let object = Signal::stored(object);

    let group = move |title: &'static str, icon: &'static str, tour: &'static str, list: Vec<&'static Op>| {
        (!list.is_empty()).then(|| {
            view! {
                <div class="op-group" data-tour=tour>
                    <h3 class="with-icon"><Icon name=icon />{title}</h3>
                    {list
                        .into_iter()
                        .map(|op| {
                            view! {
                                <button
                                    class="op-btn"
                                    class:active=move || chosen.with(|c| c.as_ref().is_some_and(|c| c.action == op.action))
                                    class:danger=op.danger
                                    on:click=move |_| chosen.set(Some(Jump { action: op.action, column: None }))
                                >
                                    {t(op.label)}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            }
        })
    };

    view! {
        <div class="ops-panel" data-tour="ops-panel">
            <nav class="op-nav" aria-label=t("可以做的操作")>
                {group(t("欄位"), "columns", "ops-columns", fields)}
                {group(t("建立"), "create", "ops-create", create)}
                {group(t("修改"), "edit", "ops-alter", alter)}
                {group(t("維護"), "settings", "ops-maintain", maintain)}
                {group(t("進階"), "other", "ops-advanced", advanced)}
                {group(t("危險操作"), "warn", "ops-danger", danger)}
            </nav>
            <datalist id="op-columns">
                {move || columns.get().into_iter().map(|name| view! { <option value=name></option> }).collect_view()}
            </datalist>
            {move || {
                let Jump { action, column } = chosen.get()?;
                let op = all.iter().find(|op| op.action == action).copied()?;
                Some(view! {
                    <section class="panel op-panel">
                        <h2 class="with-icon">
                            {op.danger.then(|| view! { <span class="danger-mark"><Icon name="warn" /></span> })}
                            {t(op.label)}
                        </h2>
                        <OpForm op=op object=object column=column on_done=on_done />
                    </section>
                })
            }}
        </div>
    }
}
