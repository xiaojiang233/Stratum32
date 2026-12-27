$ErrorActionPreference = 'Stop'
Push-Location "$PSScriptRoot/.."
try {
    $fixtures = @{ hello = 'web/public/hello.exe'; readfile = 'fixtures/readfile.exe' }
    foreach ($name in $fixtures.Keys) {
        i686-w64-mingw32-clang -Os -mno-sse -nostdlib -fno-stack-protector "fixtures/$name.c" -o $fixtures[$name] '-Wl,-e,_start,--subsystem,console,--no-insert-timestamp,-s' -lkernel32
        if ($LASTEXITCODE -ne 0) { throw "Fixture build failed for $name" }
    }
    foreach ($name in @('controls')) {
        i686-w64-mingw32-clang -Os -mno-sse -nostdlib -fno-stack-protector "fixtures/$name.c" -o "web/public/$name.exe" '-Wl,-e,_start,--subsystem,windows,--no-insert-timestamp,-s' -luser32 -lgdi32 -lkernel32
        if ($LASTEXITCODE -ne 0) { throw "Fixture build failed for $name" }
    }
} finally {
    Pop-Location
}
