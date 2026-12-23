# Makes the clips that browser.py plays: v1080 and v4k60 whole, and the
# one-minute ones that its part "mse" streams. Takes the GPU a few seconds. For development.
export LD_LIBRARY_PATH=/usr/lib/wsl/lib; d=~/.local/share/winarny/browser-test; mkdir -p $d; cd $d
S="testsrc2=s=1920x1080:r=60:d=60,scale=3840:2160,noise=alls=12:allf=t,format=yuv420p"
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "$S" -filter_complex "[0:v]split=3[a][b][c];[b]scale=1920:1080[b2];[c]scale=1280:720[c2]" $(i=0; for x in "[a] 25M 2160" "[b2] 8M 1080" "[c2] 4M 720"; do set -- $x; echo "-map $1 -c:v av1_nvenc -preset p2 -b:v $2 -g 120 -forced-idr 1 -bf 0 -movflags +frag_keyframe+empty_moov+default_base_moof stream-$3.mp4"; done)
for x in "v1080 1920:1080 12M" "v4k60 3840:2160 40M"; do set -- $x
  ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=s=1920x1080:r=60:d=15" -f lavfi -i "sine=440:d=15" -vf "scale=$2,format=yuv420p" -c:v h264_nvenc -b:v $3 -c:a aac -movflags +faststart $1.mp4
done
ls -la *.mp4
