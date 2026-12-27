#!/usr/bin/env python3
"""假的雲端服務，給本機驗收用：AWS、Azure、Google、Starfleet 用到的端點

用法：scripts/cloud-mock.py <埠> <紀錄檔> [根憑證.pem]，再把設定檔的 [cloud] test_url 設成 http://127.0.0.1:<埠>
憑證：密鑰以 mock-good 開頭才接受；Google 用任何一把服務帳號金鑰，帳號以 good@ 開頭才接受
執行個體名稱帶 reject、fail、slow、drop 時模擬：拒絕建立、建立後失敗、一直在建立、建立時斷線
"""

import base64
import hashlib
import hmac
import json
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, unquote, urlsplit
from xml.sax.saxutils import escape

LOG = sys.argv[2]
CERT = open(sys.argv[3], encoding="ascii").read() if len(sys.argv) > 3 else ""
LOCK = threading.Lock()
SECRET = "mock-good-secret"
POLLS = 2
GOOGLE = "google-project"
SUBSCRIPTION = "11111111-2222-3333-4444-555555555555"

rds = {"orders": {"class": "db.t4g.micro", "status": "available", "public": "true", "port": 5544, "user": "boss", "group": "sg-old"}}
groups = {"sg-old": set()}
azure = {"team/orders": {"location": "eastasia", "version": "17", "state": "Ready", "user": "boss", "rules": {}}}
azure_groups = {"team"}
google = {
    "orders": {"region": "asia-east1", "version": "POSTGRES_18", "state": "RUNNABLE", "networks": [{"value": "198.51.100.0/24"}], "revision": 7},
    "legacy": {"region": "asia-east1", "version": "MYSQL_8_0", "state": "RUNNABLE", "networks": [], "revision": 1},
}
fleet = {"db-1": {"name": "orders", "status": "available", "rules": [{"cidr": "198.51.100.7/32", "label": "office"}], "branches": ["br-1"]}}


def polled(item, waiting, ready):
    """查幾次以後才變成可以用"""
    item["polls"] = item.get("polls", 0) + 1
    name = item["name"]
    if "slow" in name or item["polls"] <= POLLS:
        return waiting
    return "failed" if "fail" in name else ready


class Reply(Exception):
    def __init__(self, status, body, headers=None):
        super().__init__()
        self.status, self.body, self.headers = status, body, headers or {}


def xml(name, inner, version):
    space = f"http://mock.amazonaws.com/doc/{version}/"
    result = inner if version.startswith("2016") else f"<{name}Result>{inner}</{name}Result>"
    return f'<?xml version="1.0"?>\n<{name}Response xmlns="{space}">{result}</{name}Response>'


def aws_error(status, code, message, ec2=False):
    error = f"<Error><Code>{code}</Code><Message>{escape(message)}</Message></Error>"
    return Reply(status, f"<Response><Errors>{error}</Errors></Response>" if ec2 else f"<ErrorResponse>{error}</ErrorResponse>")


def digest(key, text):
    return hmac.new(key, text.encode(), hashlib.sha256).digest()


def check_signature(host, headers, raw):
    service, region = host.split(".")[:2]
    found = re.fullmatch(
        r"AWS4-HMAC-SHA256 Credential=([^/]+)/(\d{8})/([^/]+)/([^/]+)/aws4_request, SignedHeaders=([^,]+), Signature=(\w{64})",
        headers["authorization"] or "",
    )
    assert found, "authorization"
    key_id, day, signed_region, signed_service, names, signature = found.groups()
    assert (signed_region, signed_service) == (region, service), "scope"
    values = {**{name.lower(): value for name, value in headers.items()}, "host": host}
    canonical = "".join(f"{name}:{values[name].strip()}\n" for name in names.split(";"))
    request = f"POST\n/\n\n{canonical}\n{names}\n{hashlib.sha256(raw).hexdigest()}"
    text = f"AWS4-HMAC-SHA256\n{values['x-amz-date']}\n{day}/{region}/{service}/aws4_request\n{hashlib.sha256(request.encode()).hexdigest()}"
    key = f"AWS4{SECRET}".encode()
    for part in (day, region, service, "aws4_request"):
        key = digest(key, part)
    if not hmac.compare_digest(digest(key, text).hex(), signature):
        raise aws_error(403, "SignatureDoesNotMatch", "The request signature we calculated does not match")
    return key_id


def rds_xml(name, item):
    endpoint = f"<Endpoint><Address>{name}.mock.ap-northeast-1.rds.amazonaws.com</Address><Port>{item['port']}</Port></Endpoint>"
    return (
        f"<DBInstance><DBInstanceIdentifier>{name}</DBInstanceIdentifier><Engine>postgres</Engine><EngineVersion>18.1</EngineVersion>"
        f"<DBInstanceStatus>{item['status']}</DBInstanceStatus><MasterUsername>{item['user']}</MasterUsername>"
        f"{endpoint if item['status'] == 'available' else ''}<PubliclyAccessible>{item['public']}</PubliclyAccessible>"
        f"<VpcSecurityGroups><VpcSecurityGroupMembership><VpcSecurityGroupId>{item['group']}</VpcSecurityGroupId></VpcSecurityGroupMembership></VpcSecurityGroups></DBInstance>"
    )


def aws(host, headers, raw):
    check_signature(host, headers, raw)
    form = dict(parse_qsl(raw.decode()))
    action, version = form["Action"], form["Version"]

    def ok(inner):
        raise Reply(200, xml(action, inner, version))

    if action == "GetCallerIdentity":
        ok("<Arn>arn:aws:iam::123456789012:user/dev&amp;ops</Arn>")
    if action == "DescribeRegions":
        ok("<regionInfo>" + "".join(f"<item><regionName>{name}</regionName></item>" for name in ("us-east-1", "ap-northeast-1")) + "</regionInfo>")
    if action == "DescribeDBInstances":
        wanted = form.get("DBInstanceIdentifier")
        if wanted is None:
            assert form["Filters.Filter.1.Values.Value.1"] == "postgres"
            first, rest = ("", list(rds.items())[1:]) if form.get("Marker") else ("<Marker>page/2</Marker>", list(rds.items())[:1])
            ok(first + "<DBInstances>" + "".join(rds_xml(*item) for item in rest) + "</DBInstances>")
        if wanted not in rds:
            raise aws_error(404, "DBInstanceNotFound", f"DBInstance {wanted} not found.")
        if rds[wanted]["status"] == "creating":
            rds[wanted]["status"] = polled(rds[wanted], "creating", "available")
        ok("<DBInstances>" + rds_xml(wanted, rds[wanted]) + "</DBInstances>")
    if action == "DescribeDBEngineVersions":
        names = ["18.1"] if form.get("DefaultOnly") else ["9.6.24", "17.7", "18.1", "16.11"]
        ok("<DBEngineVersions>" + "".join(f"<DBEngineVersion><EngineVersion>{name}</EngineVersion></DBEngineVersion>" for name in names) + "</DBEngineVersions>")
    if action == "DescribeOrderableDBInstanceOptions":
        rows = [("db.t4g.micro", "gp3", "true"), ("db.t4g.micro", "gp2", "true"), ("db.m8g.large", "io2", "false")]
        ok("<OrderableDBInstanceOptions>" + "".join(
            f"<OrderableDBInstanceOption><DBInstanceClass>{name}</DBInstanceClass><StorageType>{kind}</StorageType><MultiAZCapable>{multi}</MultiAZCapable>"
            f"<MinStorageSize>20</MinStorageSize><MaxStorageSize>65536</MaxStorageSize></OrderableDBInstanceOption>" for name, kind, multi in rows
        ) + "</OrderableDBInstanceOptions>")
    if action == "CreateSecurityGroup":
        name = f"sg-{len(groups):04}"
        groups[name] = set()
        ok(f"<groupId>{name}</groupId>")
    if action == "DeleteSecurityGroup":
        del groups[form["GroupId"]]
        ok("<return>true</return>")
    if action == "AuthorizeSecurityGroupIngress":
        rule = (form["IpPermissions.1.FromPort"], form["IpPermissions.1.IpRanges.1.CidrIp"])
        if rule in groups[form["GroupId"]]:
            raise aws_error(400, "InvalidPermission.Duplicate", "the specified rule already exists", ec2=True)
        groups[form["GroupId"]].add(rule)
        ok("<return>true</return>")
    if action == "CreateDBInstance":
        name = form["DBInstanceIdentifier"]
        if "reject" in name:
            raise aws_error(400, "InvalidParameterCombination", f"Cannot create with password {form['MasterUserPassword']} and key {SECRET}")
        rds[name] = {"name": name, "class": form["DBInstanceClass"], "status": "creating", "public": form["PubliclyAccessible"], "port": 5432,
                     "user": form["MasterUsername"], "group": form.get("VpcSecurityGroupIds.VpcSecurityGroupId.1", "sg-old")}
        if "drop" in name:
            raise ConnectionAbortedError
        ok("<DBInstance/>")
    raise aws_error(400, "InvalidAction", action)


def azure_server(key, item):
    group, name = key.split("/")
    path = f"/subscriptions/{SUBSCRIPTION}/resourceGroups/{group}/providers/Microsoft.DBforPostgreSQL/flexibleServers/{name}"
    return {"id": path, "name": name, "location": item["location"], "properties": {
        "state": item["state"], "version": item["version"], "minorVersion": "7", "administratorLogin": item["user"],
        "fullyQualifiedDomainName": f"{name}.postgres.database.azure.com", "network": {"publicNetworkAccess": item.get("access", "Enabled")}}}


def azure_error(status, code, message):
    return Reply(status, {"error": {"code": code, "message": message}})


def azure_api(method, path, query, body):
    root = f"/subscriptions/{SUBSCRIPTION}"
    assert "api-version" in query, "api-version"
    if not path.startswith(root):
        raise azure_error(404, "SubscriptionNotFound", "The subscription could not be found.")
    rest = path[len(root):]
    if rest == "":
        raise Reply(200, {"displayName": "Mock 訂閱"})
    if rest == "/locations":
        raise Reply(200, {"value": [{"name": "eastasia", "displayName": "East Asia", "metadata": {"regionType": "Physical"}},
                                    {"name": "global", "displayName": "Global", "metadata": {"regionType": "Logical"}}]})
    if rest == "/resourcegroups":
        raise Reply(200, {"value": [{"name": name} for name in sorted(azure_groups)]})
    if found := re.fullmatch(r"/resourcegroups/([^/]+)", rest):
        if method == "PUT":
            azure_groups.add(found[1])
        elif found[1] not in azure_groups:
            raise azure_error(404, "ResourceGroupNotFound", "Resource group could not be found.")
        raise Reply(200, {"name": found[1]})
    if rest == "/providers/Microsoft.DBforPostgreSQL/flexibleServers":
        page = list(azure.items())
        if "skip" in query:
            raise Reply(200, {"value": [azure_server(*item) for item in page[1:]]})
        raise Reply(200, {"value": [azure_server(*item) for item in page[:1]], "nextLink": f"https://management.azure.com{path}?api-version=1&skip=1"})
    if rest.startswith("/providers/Microsoft.DBforPostgreSQL/locations/eastasia/operations/"):
        item = azure[unquote(rest.rsplit("/", 1)[1]).replace("~", "/")]
        status = polled(item, "InProgress", "Succeeded")
        if status == "failed":
            raise Reply(200, {"status": "Failed", "error": {"code": "Quota", "message": "The quota for this size is used up."}})
        if status == "Succeeded":
            item["state"] = "Ready"
        raise Reply(200, {"status": status})
    if rest.endswith("/capabilities"):
        sku = {"name": "Standard_B1ms", "vCores": 1, "supportedMemoryPerVcoreMb": 2048, "supportedHaMode": []}
        big = {"name": "Standard_D2ds_v5", "vCores": 2, "supportedMemoryPerVcoreMb": 4096, "supportedHaMode": ["SameZone"]}
        disk = [{"name": "ManagedDisk", "supportedStorageMb": [{"storageSizeMb": 65536}, {"storageSizeMb": 32768}]}]
        raise Reply(200, {"value": [{"supportedServerVersions": [{"name": "16"}, {"name": "17"}, {"name": "18"}, {"name": "11", "status": "Disabled"}], "supportedServerEditions": [
            {"name": "Burstable", "supportedServerSkus": [sku], "supportedStorageEditions": disk},
            {"name": "GeneralPurpose", "supportedServerSkus": [big], "supportedStorageEditions": disk}]}]})
    if found := re.fullmatch(r"/resourceGroups/([^/]+)/providers/Microsoft.DBforPostgreSQL/flexibleServers/([^/]+)(?:/firewallRules/([^/]+))?", rest):
        key = f"{unquote(found[1])}/{unquote(found[2])}"
        if found[3]:
            item = azure[key]
            item["busy"] = not item.get("busy", True)
            if item["busy"]:
                raise azure_error(409, "ServerIsBusy", "Cannot complete the operation because the server is busy.")
            item["rules"][found[3]] = body["properties"]
            raise Reply(202, "")
        if method == "GET":
            if key not in azure:
                raise azure_error(404, "ResourceNotFound", "The resource was not found.")
            raise Reply(200, azure_server(key, azure[key]))
        if "reject" in key:
            raise azure_error(400, "ParameterOutOfRange", "The storage size is not supported.")
        azure[key] = {"name": found[2], "location": body["location"], "version": body["properties"]["version"], "state": "Creating", "rules": {},
                      "user": body["properties"]["administratorLogin"], "access": body["properties"]["network"]["publicNetworkAccess"]}
        operation = f"https://management.azure.com{root}/providers/Microsoft.DBforPostgreSQL/locations/eastasia/operations/{key.replace('/', '~')}"
        raise Reply(202, "", {"Azure-AsyncOperation": f"{operation}?api-version=1"})
    raise azure_error(404, "NotFound", path)


def google_instance(name, item):
    addresses = [{"type": "OUTGOING", "ipAddress": "192.0.2.1"}, {"type": "PRIMARY", "ipAddress": "192.0.2.10"}]
    return {"name": name, "region": item["region"], "databaseVersion": item["version"], "state": item["state"],
            "ipAddresses": addresses if item["state"] == "RUNNABLE" else [], "serverCaCert": {"cert": CERT},
            "settings": {"settingsVersion": str(item["revision"]), "ipConfiguration": {"authorizedNetworks": item["networks"]}}}


def google_error(status, message):
    return Reply(status, {"error": {"code": status, "message": message}})


def google_api(method, path, query, body):
    if path == "/v1/flags":
        raise Reply(200, {"items": [{"name": "a", "appliesTo": ["MYSQL_8_0"]}, {"name": "b", "appliesTo": ["POSTGRES_16", "POSTGRES_18", "POSTGRES_17", "POSTGRES_19"]},
                                    {"name": "c", "appliesTo": ["POSTGRES_9_6", "POSTGRES_18"]}]})
    root = f"/v1/projects/{GOOGLE}"
    if not path.startswith(root):
        raise google_error(403, "The client is not authorized to make this request.")
    rest = path[len(root):]
    if rest == "/tiers":
        raise Reply(200, {"items": [
            {"tier": "D0", "RAM": "134217728", "region": ["asia-east1"]}, {"tier": "db-n1-standard-1", "RAM": "1", "region": ["asia-east1"]},
            {"tier": "db-f1-micro", "RAM": "643825664", "region": ["asia-east1", "us-central1"]},
            {"tier": "db-custom-2-7680", "RAM": "8053063680", "region": ["asia-east1"]},
            {"tier": "db-perf-optimized-N-2", "RAM": "17179869184", "region": ["us-central1", "asia-east1"]}]})
    if rest == "/instances" and method == "GET":
        raise Reply(200, {"items": [google_instance(*item) for item in google.items()]})
    if rest == "/instances":
        name = body["name"]
        if "reject" in name:
            raise google_error(400, "Invalid request: Invalid Tier for (POSTGRES_18, ENTERPRISE) Edition.")
        google[name] = {"name": name, "region": body["region"], "version": body["databaseVersion"], "state": "PENDING_CREATE", "revision": 1,
                        "networks": body["settings"]["ipConfiguration"]["authorizedNetworks"]}
        raise Reply(200, {"status": "PENDING"})
    if found := re.fullmatch(r"/instances/([^/]+)", rest):
        item = google.get(unquote(found[1]))
        if item is None:
            raise google_error(404, "The Cloud SQL instance does not exist.")
        if method == "PATCH":
            if body["settings"]["settingsVersion"] != str(item["revision"]):
                raise google_error(412, "Settings version does not match.")
            item["networks"], item["revision"] = body["settings"]["ipConfiguration"]["authorizedNetworks"], item["revision"] + 1
            raise Reply(200, {"status": "PENDING"})
        if item["state"] == "PENDING_CREATE":
            item["state"] = polled(item, "PENDING_CREATE", "RUNNABLE").upper()
        raise Reply(200, google_instance(unquote(found[1]), item))
    raise google_error(404, "Not found")


def fleet_database(key, item, role=None):
    found = {"id": key, "name": item["name"], "region": "us-east-1", "pg_version": "18", "status": item["status"], "domain": f"{item['name']}.db.pgedge.io",
             "port": 5432, "branch_count": len(item.get("branches", [])), "ip_allowlist": {"rules": item["rules"]}}
    if role and item["status"] == "available":
        found["connection"] = {"host": found["domain"], "port": 5432, "database": item["name"], "username": role, "password": f"fleet-{role}-{key}"}
    return found


def fleet_api(method, path, query, body):
    if path == "/managed/v1/regions":
        raise Reply(200, [{"region": "us-east-1"}])
    if path == "/managed/v1/pg-versions":
        raise Reply(200, [{"version": "17"}, {"version": "18", "default": True}])
    if path == "/managed/v1/sizes":
        raise Reply(200, [{"name": "small", "display_name": "Small", "cpu_limit": "500m", "memory_limit": "1Gi", "storage_size": "10Gi", "status": "active"},
                          {"name": "old", "display_name": "Old", "cpu_limit": "1", "memory_limit": "1Gi", "storage_size": "10Gi", "status": "retired"}])
    role = query.get("user_type")
    if path == "/managed/v1/databases" and method == "GET":
        items = [fleet_database(*item) for item in fleet.items()]
        raise Reply(200, items[int(query["offset"]):][: int(query["limit"])])
    if path == "/managed/v1/databases":
        if "reject" in body["name"]:
            raise Reply(422, {"message": "This plan allows only one database."})
        key = f"db-{len(fleet) + 1}"
        fleet[key] = {"name": body["name"], "status": "creating", "rules": body.get("ip_allowlist", {}).get("rules", [])}
        raise Reply(201, fleet_database(key, fleet[key]))
    if found := re.fullmatch(r"/managed/v1/databases/([^/]+)(/branches(?:/([^/]+))?)?", path):
        item = fleet.get(unquote(found[1]))
        if item is None:
            raise Reply(404, {"message": "Database not found"})
        branch = {"name": "preview", "status": "available", "rules": []}
        if found[2] == "/branches":
            raise Reply(200, [fleet_database(key, branch) for key in item.get("branches", [])])
        if found[3]:
            raise Reply(200, fleet_database(found[3], branch, role))
        if method == "PATCH":
            item["rules"] = body["ip_allowlist"]["rules"]
        if item["status"] == "creating":
            item["status"] = polled(item, "creating", "available")
        raise Reply(200, fleet_database(found[1], item, role))
    raise Reply(404, {"message": "Not found"})


def b64(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def route(host, method, path, query, headers, raw):
    if host == "checkip.amazonaws.com":
        raise Reply(200, "203.0.113.7\n")
    if host == "truststore.pki.rds.amazonaws.com":
        raise Reply(200, CERT)
    if host.endswith(".amazonaws.com"):
        aws(host, headers, raw)
    form = dict(parse_qsl(raw.decode())) if "form" in (headers["content-type"] or "") else {}
    if host == "login.microsoftonline.com":
        if not form["client_secret"].startswith("mock-good"):
            raise Reply(401, {"error": "invalid_client", "error_description": f"AADSTS7000215: Invalid client secret provided: {form['client_secret']}"})
        raise Reply(200, {"access_token": "azure-token", "expires_in": 3599})
    if host == "oauth2.googleapis.com":
        head, claims, _ = form["assertion"].split(".")
        claims = json.loads(b64(claims))
        assert json.loads(b64(head))["alg"] == "RS256" and claims["aud"] == "https://oauth2.googleapis.com/token"
        if not claims["iss"].startswith("good@"):
            raise Reply(400, {"error": "invalid_grant", "error_description": "Invalid JWT Signature."})
        raise Reply(200, {"access_token": "google-token", "expires_in": 3599})
    body = json.loads(raw) if raw else None
    if host == "api.pgedge.com" and path == "/account/v1/oauth/token":
        if not body["client_secret"].startswith("mock-good"):
            raise Reply(401, {"message": "invalid client credentials"})
        raise Reply(200, {"access_token": "fleet-token", "expires_in": 3600})
    apis = {"management.azure.com": ("azure-token", azure_api), "sqladmin.googleapis.com": ("google-token", google_api), "api.pgedge.com": ("fleet-token", fleet_api)}
    token, api = apis[host]
    if headers["authorization"] != f"Bearer {token}":
        raise Reply(401, {"error": {"code": "Unauthenticated", "message": "missing token"}})
    api(method, path, query, body)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def handle_any(self):
        raw = self.rfile.read(int(self.headers["content-length"] or 0))
        url = urlsplit(self.path)
        _, host, path = (url.path + "/").split("/", 2)
        path = "/" + path[:-1]
        entry = {"method": self.command, "host": host, "path": path, "query": url.query, "body": raw.decode()}
        try:
            with LOCK, open(LOG, "a", encoding="utf-8") as log:
                log.write(json.dumps(entry, ensure_ascii=False) + "\n")
                if host == "state":
                    raise Reply(200, {"groups": {name: sorted(rules) for name, rules in groups.items()}, "rds": rds, "azure": azure, "google": google, "fleet": fleet})
                route(host, self.command, path, dict(parse_qsl(url.query)), self.headers, raw)
        except Reply as reply:
            status, body, headers = reply.status, reply.body, reply.headers
        except ConnectionAbortedError:
            self.close_connection = True
            return
        except (AssertionError, KeyError, ValueError) as error:
            status, body, headers = 500, {"error": {"code": "mock", "message": f"mock: {error!r}"}}, {}
        data = body.encode() if isinstance(body, str) else json.dumps(body, ensure_ascii=False).encode()
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, value)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_any


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
