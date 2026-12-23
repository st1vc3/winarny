# For video-seen-test.ps1. The stream has no clock, so this looks at the part
# in which pictures were sent while the video was in full view: the last third
# before Firefox closed. Prints how many differ from the one before.
cd "$(dirname "$0")"; n=$1
grep -hE '^\[.*(4K:|\.mp4|\.webm|v1080|seen|decoders|FAILED)' ~/.local/share/winarny/logs/run.log | sed -E 's/"(callbacks|error|codec|buffered_s)": [^,}]*,? ?//g' | cut -c1-260
N=$(ffprobe -v error -count_packets -show_entries stream=nb_read_packets -of csv=p=0 $n.hevc); a=$((N*55/100)); b=$((N*75/100))
ffmpeg -hide_banner -loglevel fatal -i $n.hevc -vf "select='between(n,$a,$b)',scale=96:54:flags=area,format=gray" -fps_mode passthrough -f rawvideo - | python3 video-seen.py
ffmpeg -hide_banner -loglevel fatal -y -i $n.hevc -vf "select='between(n,$a,$b)*not(mod(n,$(((b-a)/12+1))))',scale=480:-1,tile=4x3" -fps_mode passthrough -frames:v 1 $n.png