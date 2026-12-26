# ---- ffmpeg: static, audio only, no network, no playlist formats ----
FROM alpine:3.25.1 AS ffmpeg
RUN apk add --no-cache gcc make musl-dev nasm xz zlib-dev zlib-static
# sha256 of the release whose signature was checked against FCF986EA15E6E293A5644F10B4322F04D67658D8
ADD --checksum=sha256:8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac \
    https://ffmpeg.org/releases/ffmpeg-8.1.4.tar.xz /src/ffmpeg.tar.xz
WORKDIR /src
# mov also reads mp4, m4a, m4v and 3gp; matroska also reads webm.
# h264, hevc, m4v and mpegvideo only let mpegps tell a video track from an audio one.
# hls, dash, concat and friends stay out: they open other files.
# musl gives threads 128 KiB of stack by default, too little for some decoders.
RUN tar xf ffmpeg.tar.xz --strip-components=1 \
 && ./configure \
      --prefix=/usr --enable-pic --extra-ldexeflags="-static-pie -Wl,-z,stack-size=2097152" \
      --disable-everything --disable-autodetect --disable-network --disable-debug --disable-doc \
      --disable-programs --enable-ffmpeg --disable-avdevice --disable-swscale --enable-zlib \
      --enable-protocol=file,pipe \
      --enable-demuxer=aac,ac3,aiff,amr,amrnb,amrwb,ape,asf,au,avi,caf,dts,dtshd,eac3,flac,flv,h264,hevc,loas,m4v,matroska,mov,mp3,mpc,mpc8,mpegps,mpegts,mpegvideo,ogg,rm,tak,truehd,tta,voc,w64,wav,wv \
      --enable-decoder='aac,aac_latm,ac3,adpcm_*,alac,als,amrnb,amrwb,ape,atrac3,atrac3p,cook,dca,eac3,flac,g723_1,g729,gsm,gsm_ms,ilbc,mace3,mace6,mlp,mp1float,mp2float,mp3float,mp3adufloat,mp3on4float,mpc7,mpc8,nellymoser,opus,pcm_*,qdm2,qdmc,ra_144,ra_288,sipr,speex,tak,truehd,tta,vorbis,wavpack,wmalossless,wmapro,wmav1,wmav2,wmavoice' \
      --enable-parser=aac,aac_latm,ac3,amr,cook,dca,flac,g723_1,g729,gsm,mlp,mpegaudio,opus,sipr,tak,vorbis \
      --enable-encoder=aac,pcm_f32le \
      --enable-muxer=ipod,mp4,pcm_f32le \
      --enable-filter=aformat,anull,aresample,atrim \
 && make -j"$(nproc)" ffmpeg \
 && strip ffmpeg \
 && install -D ffmpeg /out/usr/bin/ffmpeg \
 && install -D -m 644 /etc/ssl/certs/ca-certificates.crt /out/etc/ssl/certs/ca-certificates.crt \
 && /out/usr/bin/ffmpeg -hide_banner -version

# ---- app: static glibc, whose sin/exp/memcpy pick AVX2/FMA versions at run time (musl's do not) ----
FROM rust:1.100.1-slim-trixie AS app
WORKDIR /app
ENV CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu \
    RUSTFLAGS="-C target-feature=+crt-static -C target-cpu=x86-64-v3"
# dependencies alone, so that this layer is reused until Cargo.toml or Cargo.lock changes
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs \
 && cargo build --release --locked --bin player \
 && rm -r src
COPY . .
# COPY keeps old file times, which cargo would take for "unchanged"
RUN find src -name '*.rs' -exec touch {} + \
 && cargo build --release --locked --bin player \
 && install -D target/x86_64-unknown-linux-gnu/release/player /out/player && ls -l /out/player

# ---- final: the server, ffmpeg, and yt-dlp with Deno, which YouTube's player code needs ----
FROM alpine:3.25.1
# sites change often: when links stop working, raise this version
RUN apk add --no-cache deno python3 \
 && python3 -m venv /opt/yt-dlp \
 && /opt/yt-dlp/bin/pip install --no-cache-dir --only-binary :all: 'yt-dlp[default]==2026.12.12' \
 && /opt/yt-dlp/bin/python -m pip uninstall -y pip \
 && ln -s /opt/yt-dlp/bin/yt-dlp /usr/bin/yt-dlp
COPY --from=ffmpeg /out/ /
COPY --from=app /out/player /player
ENV PATH=/usr/bin:/bin HOME=/tmp DENO_DIR=/tmp/deno DENO_NO_UPDATE_CHECK=1 PYTHONDONTWRITEBYTECODE=1 \
    FORGET_FILES=/usr/bin:/usr/lib:/opt:/tmp/deno
USER 65532:65532
RUN deno --version && yt-dlp --version && ffmpeg -hide_banner -version | head -1
ENTRYPOINT ["/player"]
