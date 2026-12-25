#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# 鸿蒙 HAP 自签（OpenHarmony 本地调试签名，无需华为账号）
#
# 用法：
#   ./scripts/sign-harmony-hap.sh <udid> [unsigned.hap]
#   UDID 获取：hdc shell bm get --udid（设备连上后）
#
# 依赖：DevEco Studio（自带 hap-sign-tool.jar / OpenHarmony.p12 / profile 模板）
# 产物：dist/mobile/sglink-harmony-signed.hap
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DC="${DEVECO_HOME:-/Applications/DevEco-Studio.app/Contents}"
TC="$DC/sdk/default/openharmony/toolchains/lib"
export JAVA_HOME="${JAVA_HOME:-$DC/jbr/Contents/Home}"
JAVA="$JAVA_HOME/bin/java"
JAR="$TC/hap-sign-tool.jar"
[ -f "$JAR" ] || { echo "hap-sign-tool.jar not found under $TC" >&2; exit 2; }

UDID="${1:?usage: sign-harmony-hap.sh <udid> [hap]}"
HAP="${2:-$ROOT/bindings/harmony/app/entry/build/default/outputs/default/entry-default-unsigned.hap}"
[ -f "$HAP" ] || { echo "unsigned HAP not found: $HAP (先跑 ./scripts/build-harmony-hap.sh)" >&2; exit 2; }

WORK="$ROOT/dist/mobile/ohos-sign"
mkdir -p "$WORK"
KEYSTORE="$WORK/sglink-app.p12"
KEY_ALIAS="sglink-app-key"
KEY_PWD="sglink123"
STORE_PWD="sglink123"
APP_CERT="$WORK/sglink-app-cert.cer"
PROFILE_JSON="$WORK/sglink-profile.json"
PROFILE_P7B="$WORK/sglink-profile.p7b"
OUT="$ROOT/dist/mobile/sglink-harmony-signed.hap"

echo ">> 1/5 生成应用密钥对"
if [ ! -f "$KEYSTORE" ]; then
  "$JAVA" -jar "$JAR" generate-keypair \
    -keyAlias "$KEY_ALIAS" -keyPwd "$KEY_PWD" -keyAlg ECC -keySize NIST-P-256 \
    -keystoreFile "$KEYSTORE" -keystorePwd "$STORE_PWD" >/dev/null
fi

echo ">> 2/5 生成 CSR 与 app 证书（由 OpenHarmony CA 签发）"
ROOT_CA_PEM="$WORK/root-ca.cer"
SUB_CA_PEM="$WORK/sub-ca.cer"
"$JAVA_HOME/bin/keytool" -exportcert -rfc -alias "openharmony application root ca" -keystore "$TC/OpenHarmony.p12" \
  -storetype PKCS12 -storepass 123456 -file "$ROOT_CA_PEM" >/dev/null 2>&1 || true
"$JAVA_HOME/bin/keytool" -exportcert -rfc -alias "openharmony application ca" -keystore "$TC/OpenHarmony.p12" \
  -storetype PKCS12 -storepass 123456 -file "$SUB_CA_PEM" >/dev/null 2>&1 || true
"$JAVA" -jar "$JAR" generate-csr -keyAlias "$KEY_ALIAS" -keyPwd "$KEY_PWD" \
  -subject "C=CN,O=SgLink,OU=OpenSource,CN=SgLink" -signAlg SHA256withECDSA \
  -keystoreFile "$KEYSTORE" -keystorePwd "$STORE_PWD" -outFile "$WORK/sglink.csr" >/dev/null
"$JAVA" -jar "$JAR" generate-app-cert -keyAlias "$KEY_ALIAS" -keyPwd "$KEY_PWD" \
  -issuer "C=CN,O=OpenHarmony,OU=OpenHarmony Team,CN=OpenHarmony Application CA" \
  -issuerKeyAlias "openharmony application ca" -issuerKeyPwd 123456 \
  -subject "C=CN,O=SgLink,OU=OpenSource,CN=SgLink" -signAlg SHA256withECDSA \
  -keystoreFile "$KEYSTORE" -keystorePwd "$STORE_PWD" \
  -issuerKeystoreFile "$TC/OpenHarmony.p12" -issuerKeystorePwd 123456 \
  -outForm certChain -rootCaCertFile "$ROOT_CA_PEM" \
  -subCaCertFile "$SUB_CA_PEM" -outFile "$APP_CERT" >/dev/null
# 应用证书（链中第一张）写入 profile
awk '/BEGIN CERTIFICATE/{n++} n==1' "$APP_CERT" > "$WORK/app-leaf.pem"
[ -s "$WORK/app-leaf.pem" ] || { echo "app-leaf.pem 提取失败" >&2; exit 3; }

echo ">> 3/5 生成带 bundleName/UDID/证书的 profile"
python3 - "$TC/UnsgnedDebugProfileTemplate.json" "$WORK/app-leaf.pem" "$PROFILE_JSON" "$UDID" <<'PY'
import json, sys, time, pathlib
template, cert_path, out, udid = sys.argv[1:5]
data = json.loads(pathlib.Path(template).read_text())
cert = pathlib.Path(cert_path).read_text()
now = int(time.time())
data['validity'] = {'not-before': now - 3600, 'not-after': now + 365 * 24 * 3600}
data['bundle-info']['bundle-name'] = 'com.sglink.harmony'
data['bundle-info']['developer-id'] = 'sglink'
data['bundle-info']['development-certificate'] = cert
data['debug-info'] = {'device-ids': [udid], 'device-id-type': 'udid'}
data['uuid'] = 'fe686e1b-3770-4824-a938-961b140a7c98'
pathlib.Path(out).write_text(json.dumps(data, indent=2))
print('   profile bundle-name = com.sglink.harmony, udid =', udid)
PY

echo ">> 4/5 签名 profile（debug 证书，localSign）"
"$JAVA" -jar "$JAR" sign-profile -mode localSign -keyAlias "openharmony application profile debug" \
  -keyPwd 123456 -signAlg SHA256withECDSA -profileCertFile "$TC/OpenHarmonyProfileDebug.pem" \
  -keystoreFile "$TC/OpenHarmony.p12" -keystorePwd 123456 \
  -inFile "$PROFILE_JSON" -outFile "$PROFILE_P7B" >/dev/null

echo ">> 5/5 签名 HAP"
"$JAVA" -jar "$JAR" sign-app -mode localSign -keyAlias "$KEY_ALIAS" -keyPwd "$KEY_PWD" \
  -signAlg SHA256withECDSA -appCertFile "$APP_CERT" \
  -profileFile "$PROFILE_P7B" -inFile "$HAP" \
  -keystoreFile "$KEYSTORE" -keystorePwd "$STORE_PWD" \
  -outFile "$OUT" >/dev/null

echo ">> 校验签名"
"$JAVA" -jar "$JAR" verify-app -inFile "$OUT" -outCertChain "$WORK/verify-cert.cer" \
  -outProfile "$WORK/verify-profile.p7b" 2>&1 | tail -2
echo ">> 产物：$OUT"
