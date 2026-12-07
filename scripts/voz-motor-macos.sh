#!/usr/bin/env bash
# Monta o pacote do motor de voz para macOS (docs/AO_VIVO_SPEC.md, passo 4): o
# mesmo Piper (falar) e o parakeet-cli do whisper.cpp (ouvir, com Metal) do
# scripts/voz-motor.sh, compilados do código oficial nos mesmos commits.
#
# Uso: scripts/voz-motor-macos.sh <pasta de trabalho>
# Saída: <pasta>/coliseu-voz-motor-macos-<arch>.tar.gz (+ o SHA-256 no fim).
# O código-fonte correspondente (GPL) é o mesmo do pacote de Linux
# (coliseu-voz-motor-fontes.tar.gz), já que os commits são os mesmos.
set -euo pipefail

PIPER_COMMIT=de58f1d636f8b4f9cc839f67a34e45f45b6e7fa7
WHISPER_TAG=v1.9.6
WHISPER_COMMIT=96ec4d9823e9d0211944172da35f9f29134af990
ESPEAK_ANTIGO=212928b394a96e8fd2096616bfd54e17845c48f6
ESPEAK_COMMIT=724808c5a83f9ef95fdd0db886ba7ba537ff224a
VERSAO=2
ORT_VERSAO=1.22.0

[ "$(uname -s)" = "Darwin" ] || { echo "só macOS" >&2; exit 1; }
case "$(uname -m)" in
  arm64) ARCH=arm64 ;;
  x86_64) ARCH=x86_64 ;;
  *) echo "arquitetura não suportada" >&2; exit 1 ;;
esac
NOME=coliseu-voz-motor-macos-$ARCH
JOBS=$(sysctl -n hw.ncpu)
mkdir -p "${1:?pasta de trabalho}"
W=$(cd "$1" && pwd)
cd "$W"

buscar() { # <pasta> <repo> <commit>
  if [ "$(git -C "$1" rev-parse HEAD 2>/dev/null)" != "$3" ]; then
    rm -rf "$1" && mkdir "$1"
    git -C "$1" init -q
    git -C "$1" fetch -q --depth 1 "$2" "$3"
    git -C "$1" checkout -q FETCH_HEAD
  fi
  [ "$(git -C "$1" rev-parse HEAD)" = "$3" ] || { echo "commit de $1 diferente do esperado" >&2; exit 1; }
}

# 1. Piper, com o espeak-ng do Piper em Python (ver scripts/voz-motor.sh).
buscar piper-src https://github.com/OHF-Voice/piper1-gpl.git "$PIPER_COMMIT"
grep -q "$ESPEAK_COMMIT" piper-src/CMakeLists.txt || { echo "o Piper em Python mudou de espeak-ng: revise" >&2; exit 1; }
perl -pi -e "s/$ESPEAK_ANTIGO/$ESPEAK_COMMIT/" piper-src/libpiper/CMakeLists.txt
grep -q "$ESPEAK_COMMIT" piper-src/libpiper/CMakeLists.txt || { echo "não deu para trocar o espeak-ng do libpiper" >&2; exit 1; }

# 2. Compila. Sem ONNXRUNTIME_DIR o CMake do Piper baixa o onnxruntime $ORT_VERSAO
# do NuGet da Microsoft conferindo o SHA-256 (o mesmo pacote do Linux).
(cd piper-src/libpiper \
  && cmake -B build -DCMAKE_BUILD_TYPE=Release -DONNXRUNTIME_VERSION="$ORT_VERSAO" \
       -DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 -DCMAKE_INSTALL_PREFIX="$PWD/install" >/dev/null \
  && cmake --build build -j "$JOBS" >/dev/null \
  && cmake --install build >/dev/null)
I=$W/piper-src/libpiper/install
ORT=$(ls -d "$W"/piper-src/libpiper/lib/onnxruntime-osx-*-"$ORT_VERSAO")

# 3. whisper.cpp: parakeet-cli estático, com Metal (shaders embutidos no programa).
buscar whisper-src https://github.com/ggml-org/whisper.cpp.git "$WHISPER_COMMIT"
(cd whisper-src && cmake -B build -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
  -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 \
  -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF -DCMAKE_INSTALL_PREFIX="$PWD/install" >/dev/null \
  && cmake --build build -j "$JOBS" --target parakeet-cli >/dev/null)
PARAKEET=$(find "$W/whisper-src/build" -type f -name parakeet-cli -perm -u+x | head -1)
[ -n "$PARAKEET" ] || { echo "parakeet-cli não foi gerado" >&2; exit 1; }

# 4. Pacote: bin/ lib/ share/espeak-ng-data + licenças e de onde veio o código.
P=$W/pacote/$NOME
rm -rf "$W/pacote" && mkdir -p "$P/bin" "$P/lib" "$P/share" "$P/licencas"
cp "$I/bin/piper_exe" "$PARAKEET" "$P/bin/"
cp "$I/lib/libpiper.dylib" "$P/lib/"
cp "$ORT/lib/libonnxruntime.$ORT_VERSAO.dylib" "$P/lib/"
cp -r "$I/share/espeak-ng-data" "$P/share/"
echo "$VERSAO" > "$P/VERSAO"

# As bibliotecas são achadas ao lado do programa (../lib), sem DYLD_LIBRARY_PATH.
for f in "$P/bin/piper_exe" "$P/lib/libpiper.dylib"; do
  for dep in $(otool -L "$f" | awk 'NR>1 {print $1}' | grep -E 'libpiper|libonnxruntime'); do
    install_name_tool -change "$dep" "@rpath/$(basename "$dep")" "$f" 2>/dev/null
  done
done
install_name_tool -id @rpath/libpiper.dylib "$P/lib/libpiper.dylib"
install_name_tool -id "@rpath/libonnxruntime.$ORT_VERSAO.dylib" "$P/lib/libonnxruntime.$ORT_VERSAO.dylib"
install_name_tool -add_rpath @executable_path/../lib "$P/bin/piper_exe" 2>/dev/null || true
install_name_tool -add_rpath @loader_path "$P/lib/libpiper.dylib" 2>/dev/null || true
# install_name_tool invalida a assinatura: assina de novo (ad hoc, obrigatório no arm64).
for f in "$P"/bin/* "$P"/lib/*.dylib; do codesign -f -s - "$f" 2>/dev/null; done

cp piper-src/COPYING "$P/licencas/Piper-e-espeak-ng-GPL-3.0.txt"
cp "$ORT/LICENSE" "$P/licencas/onnxruntime-MIT.txt"
cp "$ORT/ThirdPartyNotices.txt" "$P/licencas/onnxruntime-ThirdPartyNotices.txt"
cp whisper-src/LICENSE "$P/licencas/whisper.cpp-MIT.txt"
cat > "$P/FONTE.txt" <<EOF
Motor de voz do Coliseu (macOS $ARCH) — programa à parte, chamado pelo Coliseu por fora.

Piper 1.8 + correções do main (GPL-3.0-or-later)
  código: https://github.com/OHF-Voice/piper1-gpl/tree/${PIPER_COMMIT}
  compilado de libpiper/ sem mudanças.
espeak-ng (GPL-3.0-or-later), commit ${ESPEAK_COMMIT} (o mesmo do Piper em Python;
  o libpiper/CMakeLists.txt foi trocado para ele):
  https://github.com/espeak-ng/espeak-ng/tree/${ESPEAK_COMMIT}
onnxruntime ${ORT_VERSAO} (MIT), pacote NuGet Microsoft.ML.OnnxRuntime.
whisper.cpp ${WHISPER_TAG} (MIT): parakeet-cli com Metal
  código: https://github.com/ggml-org/whisper.cpp/tree/${WHISPER_COMMIT}
Como montar este pacote: scripts/voz-motor-macos.sh no repositório do Coliseu.
EOF

# tar com ordem, dono e data fixos (o tar do macOS não tem --sort/--mtime).
python3 -I - "$P" "$W/$NOME.tar.gz" <<'PY'
import os, sys, tarfile, gzip
src, out = sys.argv[1], sys.argv[2]
def norm(t):
    t.uid = t.gid = 0
    t.uname = t.gname = ""
    t.mtime = 1767225600  # 2026-01-01
    return t
with open(out, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as gz, tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tar:
    for root, dirs, files in os.walk(src):
        dirs.sort()
        rel = os.path.relpath(root, src)
        if rel != ".":
            tar.add(root, arcname="./" + rel, recursive=False, filter=norm)
        for f in sorted(files):
            p = os.path.join(root, f)
            tar.add(p, arcname="./" + os.path.normpath(os.path.join(rel, f)), recursive=False, filter=norm)
PY
shasum -a 256 "$W/$NOME.tar.gz"
