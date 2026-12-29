#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    echo "Usage: $0 /path/to/FamilyArchivePhotosReader.app" >&2
    exit 2
fi
case "$1" in
    *.app) ;;
    *) echo "The destination must end in .app" >&2; exit 2 ;;
esac
if [ -e "$1" ] || [ -L "$1" ]; then
    echo "The destination already exists: $1" >&2
    exit 1
fi

source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
destination_parent=$(CDPATH= cd -- "$(dirname -- "$1")" && pwd)
destination="$destination_parent/$(basename -- "$1")"
temporary=$(mktemp -d "$destination_parent/.family-archive-photos.XXXXXXXX")
trap 'rm -rf -- "$temporary"' EXIT HUP INT TERM
bundle="$temporary/FamilyArchivePhotosReader.app"
mkdir -p "$bundle/Contents/MacOS" "$temporary/module-cache"
cat > "$bundle/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>photos-reader</string>
    <key>CFBundleIdentifier</key><string>org.familyarchive.photos-reader</string>
    <key>CFBundleName</key><string>Household Media Indexer Photos Reader</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>NSPhotoLibraryUsageDescription</key><string>Read local Photos media for the family archive.</string>
    <key>NSAppleEventsUsageDescription</key><string>Read Photos selection and metadata, and reveal exact items for manual review.</string>
</dict>
</plist>
PLIST
xcrun swiftc -module-cache-path "$temporary/module-cache" \
    -target "$(uname -m)-apple-macos14.0" "$source_dir/PhotosReader.swift" \
    -o "$bundle/Contents/MacOS/photos-reader"
codesign --force --sign - "$bundle"
# mkdir reserves the destination so a running reader is never replaced.
mkdir "$destination"
mv -- "$bundle/Contents" "$destination/"
echo "$destination/Contents/MacOS/photos-reader"
