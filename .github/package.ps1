$ErrorActionPreference = 'Stop'
$package = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).packages[0]
if ($LASTEXITCODE -or !$package.version) { throw 'Cannot read the editor version' }
$version = "v$($package.version)"
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne $version) {
    throw "Expected tag $version to match Cargo.toml"
}

$exe = 'target/release/nfspu-track-editor.exe'
node .github/verify-icon.mjs $exe assets/app-icon.ico
if ($LASTEXITCODE) { throw 'Icon verification failed' }
node -e "const fs=require('node:fs'), asi=fs.readFileSync(process.env.NFS5_TRACK_LOADER_ASI); if (!asi.length || !fs.readFileSync(process.argv[1]).includes(asi)) throw Error('Embedded Track Loader missing or different'); console.log('Verified embedded ASI bytes:', asi.length)" $exe
if ($LASTEXITCODE) { throw 'Loader verification failed' }

$loader = Split-Path $env:NFS5_TRACK_LOADER_ASI
$out = New-Item -ItemType Directory -Force target/dist
$stage = New-Item -ItemType Directory "target/package-$([guid]::NewGuid())"
$notices = New-Item -ItemType Directory "$stage/track-loader"
Copy-Item $exe,README.md,LICENSE,SKY_BUILDER.md,docs -Destination $stage -Recurse
foreach ($file in 'LICENSE','licenses','source.zip','THIRD-PARTY-NOTICES.md','VERSION.txt') {
    Copy-Item -LiteralPath (Join-Path $loader $file) -Destination $notices -Recurse
}
git archive --format=zip --output="$stage/editor-source.zip" HEAD
if ($LASTEXITCODE) { throw 'Cannot archive editor sources' }
$name = "nfspu-track-editor-$version-win64.zip"
$zip = Join-Path $out $name
Compress-Archive -Path "$stage/*" -DestinationPath $zip -Force
"$((Get-FileHash $zip).Hash.ToLowerInvariant())  $name" | Set-Content "$zip.sha256" -Encoding ascii
