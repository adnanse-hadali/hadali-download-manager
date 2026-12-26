#!/bin/sh
# Small test files in the two forms web players use. Needs ffmpeg with libvpx-vp9, opus and an H.264 encoder.
cd "$(dirname "$0")" || exit 1
make() { # name seconds
  v="testsrc2=s=128x72:r=30:d=$2"; a="sine=f=440:d=$2"
  ffmpeg -v error -y -f lavfi -i "$v" -c:v libvpx-vp9 -b:v 60k -g 30 -keyint_min 30 -f webm -dash 1 -cluster_time_limit 1000 "v$1.webm"
  ffmpeg -v error -y -f lavfi -i "$a" -c:a libopus -b:a 32k -f webm -dash 1 -cluster_time_limit 1000 "a$1.webm"
  ffmpeg -v error -y -f lavfi -i "$v" -c:v libopenh264 -b:v 60k -g 30 -movflags +frag_keyframe+empty_moov+default_base_moof "v$1.mp4"
  ffmpeg -v error -y -f lavfi -i "$a" -c:a aac -b:a 32k -movflags +empty_moov+default_base_moof -frag_duration 1000000 "a$1.mp4"
}
make "" 6
make "-ad" 3
