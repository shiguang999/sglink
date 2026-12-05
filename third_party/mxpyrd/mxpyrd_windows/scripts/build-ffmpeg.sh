#!/bin/bash
# Builds static FFmpeg (x264, NVENC, AMF, QSV via libvpl, libopus, dav1d) for mingw.
# v1.27: D3D11VA hardware decoding (h264/hevc/av1 hwaccels, d3d11va2 is
# compiled from the d3d11va objects so both are enabled; the native av1
# decoder is only used with the hwaccel, software AV1 stays on dav1d).
# v1.25: AV1 hardware encoders (av1_nvenc / av1_amf / av1_qsv) and the dav1d
# software AV1 decoder (needs meson, ninja and nasm).
# libopus (v1.19 remote sound) sits in $S/opus (opus-1.5.2 release tarball);
# mxpy_rd calls libopus directly for in-band FEC and links it from the same
# out-$arch/lib, FFmpeg gets the libopus encoder/decoder as well.
set -e
# CNB stops a job after 10 minutes without output, and the builds below log
# to files: print a line every minute so the image build is not killed (and
# the workspace silently falls back to the default image).
( while sleep 60; do echo "build-ffmpeg: still building ($(date +%H:%M))"; done ) &
KEEPALIVE=$!
trap 'kill $KEEPALIVE 2>/dev/null' EXIT
S=/root/ffbuild/src
export PATH=/usr/bin:$PATH
for arch in ${ARCHES:-x86_64 i686}; do
  P=/root/ffbuild/out-$arch
  X=$arch-w64-mingw32
  farch=$arch; [ $arch = i686 ] && farch=x86
  mkdir -p $P/include $P/lib/pkgconfig
  export PKG_CONFIG_PATH=$P/lib/pkgconfig PKG_CONFIG_LIBDIR=$P/lib/pkgconfig
  echo "== $arch x264"
  if [ ! -f $P/lib/libx264.a ]; then
    rm -rf /tmp/b-x264-$arch && cp -r $S/x264 /tmp/b-x264-$arch && cd /tmp/b-x264-$arch
    ./configure --host=$X --cross-prefix=$X- --prefix=$P --enable-static --disable-cli --disable-opencl >/tmp/x264-$arch.log 2>&1
    make -j8 >>/tmp/x264-$arch.log 2>&1 && make install >>/tmp/x264-$arch.log 2>&1
  fi
  echo "== $arch libopus"
  if [ ! -f $P/lib/libopus.a ]; then
    rm -rf /tmp/b-opus-$arch && mkdir /tmp/b-opus-$arch && cd /tmp/b-opus-$arch
    cmake $S/opus -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_C_COMPILER=$X-gcc -DCMAKE_RC_COMPILER=$X-windres \
      -DCMAKE_INSTALL_PREFIX=$P -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DOPUS_BUILD_PROGRAMS=OFF \
      -DOPUS_BUILD_TESTING=OFF -DOPUS_STACK_PROTECTOR=OFF -DOPUS_FORTIFY_SOURCE=OFF >/tmp/opus-$arch.log 2>&1
    make -j8 >>/tmp/opus-$arch.log 2>&1 && make install >>/tmp/opus-$arch.log 2>&1
    [ -f $P/lib/libopus.a ] || { tail -20 /tmp/opus-$arch.log; exit 1; }
  fi
  echo "== $arch dav1d"
  if [ ! -f $P/lib/libdav1d.a ]; then
    cpuf=$arch; [ $arch = i686 ] && cpuf=x86
    cat > /tmp/dav1d-$arch.cross <<EOF
[binaries]
c = '$X-gcc'
ar = '$X-ar'
strip = '$X-strip'
windres = '$X-windres'
[host_machine]
system = 'windows'
cpu_family = '$cpuf'
cpu = '$arch'
endian = 'little'
EOF
    rm -rf /tmp/b-dav1d-$arch
    meson setup /tmp/b-dav1d-$arch $S/dav1d --cross-file /tmp/dav1d-$arch.cross --prefix=$P --libdir=lib \
      --buildtype=release --default-library=static -Denable_tools=false -Denable_tests=false >/tmp/dav1d-$arch.log 2>&1 \
      && ninja -C /tmp/b-dav1d-$arch install >>/tmp/dav1d-$arch.log 2>&1 \
      || { tail -20 /tmp/dav1d-$arch.log; exit 1; }
  fi
  echo "== $arch nvcodec/amf headers"
  make -C $S/nv-codec-headers PREFIX=$P install >/dev/null
  rm -rf $P/include/AMF && cp -r $S/AMF/amf/public/include $P/include/AMF
  echo "== $arch libvpl"
  VPL=0
  if [ ! -f $P/lib/libvpl.a ]; then
    rm -rf /tmp/b-vpl-$arch && mkdir /tmp/b-vpl-$arch && cd /tmp/b-vpl-$arch
    if cmake $S/libvpl -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_C_COMPILER=$X-gcc -DCMAKE_CXX_COMPILER=$X-g++ \
        -DCMAKE_RC_COMPILER=$X-windres -DCMAKE_INSTALL_PREFIX=$P -DCMAKE_BUILD_TYPE=Release \
        -DBUILD_SHARED_LIBS=OFF -DBUILD_TOOLS=OFF -DBUILD_EXAMPLES=OFF -DBUILD_TESTS=OFF -DINSTALL_EXAMPLES=OFF \
        -DCMAKE_CXX_FLAGS="-static-libgcc -static-libstdc++" >/tmp/vpl-$arch.log 2>&1 \
      && make -j8 >>/tmp/vpl-$arch.log 2>&1 && make install >>/tmp/vpl-$arch.log 2>&1; then
      VPL=1
    else
      echo "libvpl build failed, QSV disabled (see /tmp/vpl-$arch.log)"
    fi
  else
    VPL=1
  fi
  echo "== $arch ffmpeg"
  QSV=""; [ $VPL = 1 ] && QSV="--enable-libvpl --enable-encoder=h264_qsv,hevc_qsv,av1_qsv"
  rm -rf /tmp/b-ff-$arch && mkdir /tmp/b-ff-$arch && cd /tmp/b-ff-$arch
  $S/ffmpeg/configure --arch=$farch --target-os=mingw32 --cross-prefix=$X- --prefix=$P \
    --pkg-config=pkg-config --pkg-config-flags=--static --enable-static --disable-shared \
    --disable-everything --disable-programs --disable-doc --disable-network --disable-avdevice \
    --disable-avfilter --disable-swresample --disable-postproc --disable-debug \
    --enable-gpl --enable-libx264 --enable-libopus --enable-libdav1d --enable-w32threads \
    --enable-ffnvcodec --enable-nvenc --enable-amf \
    --enable-encoder=libx264,h264_nvenc,hevc_nvenc,av1_nvenc,h264_amf,hevc_amf,av1_amf,libopus,aac \
    --enable-muxer=mp4 --enable-protocol=file --enable-bsf=extract_extradata \
    --enable-decoder=h264,hevc,av1,libdav1d,libopus --enable-parser=h264,hevc,av1,opus $QSV \
    --enable-d3d11va --enable-hwaccel=h264_d3d11va,hevc_d3d11va,av1_d3d11va,h264_d3d11va2,hevc_d3d11va2,av1_d3d11va2 \
    --extra-cflags="-I$P/include" --extra-ldflags="-L$P/lib" >/tmp/ff-$arch.log 2>&1 || { tail -20 /tmp/ff-$arch.log; exit 1; }
  grep -E "^(Enabled encoders|External libraries)" -A6 /tmp/ff-$arch.log | head -20 || true
  make -j8 >>/tmp/ff-$arch.log 2>&1 && make install >>/tmp/ff-$arch.log 2>&1
  pkg-config --static --libs libavformat libavcodec libswscale libavutil opus dav1d > $P/ldflags.txt
  cat $P/ldflags.txt
done
echo FF_OK
