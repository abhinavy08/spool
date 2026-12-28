#!/bin/sh
# Creates "Spool Development", a self-signed code-signing certificate, in your
# login keychain. scripts/bundle-macos.sh signs with it when it's there, so
# every build carries the same signature and macOS keeps Spool's Accessibility
# permission across rebuilds. Run it once; running it again changes nothing.
#
# The certificate only signs your own builds on this Mac. It isn't trusted for
# anything, and macOS doesn't need it to be.
#
# Undo: security delete-identity -c "Spool Development"
set -eu
name="Spool Development"

if security find-identity -p codesigning | grep -q "\"$name\""; then
    echo "\"$name\" is already in your keychain"
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cat > "$work/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CNF

# macOS's own openssl (LibreSSL): its .p12 files import with `security`, which
# Homebrew's OpenSSL 3 files don't without extra flags.
ssl=/usr/bin/openssl
$ssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$work/cert.cnf" \
    -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
pass=$($ssl rand -hex 16)
$ssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -name "$name" \
    -out "$work/cert.p12" -passout "pass:$pass"

# -T: codesign may use the key without asking each time.
security import "$work/cert.p12" -P "$pass" -T /usr/bin/codesign >/dev/null
echo "added \"$name\" to your login keychain"
echo "now run scripts/bundle-macos.sh"
