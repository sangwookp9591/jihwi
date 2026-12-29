#!/bin/sh
# Dock에서 켤 수 있는 Jihwi.app을 만든다.
#
#   scripts/bundle.sh             target/Jihwi.app
#   scripts/bundle.sh --install   만든 뒤 /Applications에 넣는다
#
# 이 컴퓨터에서만 쓸 서명을 한다. JIHWI_SIGN에 `security find-identity -v -p codesigning`에
# 나오는 인증서를 적으면 그것으로 서명한다. 그러면 다시 빌드해도 macOS가 허락한 권한이 남는다.
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
'' | --install) ;;
*)
    echo "쓰는 법: scripts/bundle.sh [--install]" >&2
    exit 2
    ;;
esac

cargo build --release --locked --bin jihwi
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/app/Cargo.toml | head -1)

app=target/Jihwi.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/jihwi "$app/Contents/MacOS/jihwi"
cp assets/Jihwi.icns "$app/Contents/Resources/Jihwi.icns"
sed "s/@VERSION@/$version/g" assets/Info.plist >"$app/Contents/Info.plist"
/usr/bin/plutil -lint -s "$app/Contents/Info.plist"
/usr/bin/codesign --force --sign "${JIHWI_SIGN:--}" "$app"
/usr/bin/codesign --verify --strict "$app"
echo "만듦: $app"

if [ "${1:-}" = --install ]; then
    # 도는 앱의 파일을 바꾸면 macOS가 그 앱을 끝낼 수 있다.
    if pgrep -f '^/Applications/Jihwi.app/' >/dev/null; then
        echo "Jihwi가 켜져 있음. ⌘Q로 끈 뒤 다시 실행하세요" >&2
        exit 1
    fi
    rm -rf /Applications/Jihwi.app
    /usr/bin/ditto "$app" /Applications/Jihwi.app
    echo "넣음: /Applications/Jihwi.app"
fi
