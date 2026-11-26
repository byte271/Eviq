# Images, audio and video

## Images

- Inspect: `identify in.png` (ImageMagick) or `python3 -c "from PIL import Image; im=Image.open('in.png'); print(im.size, im.mode)"`.
- Resize keeping aspect: `magick in.png -resize 1200x1200\> out.png` (`convert` on ImageMagick 6).
- Convert: `magick in.heic out.jpg`; `cwebp -q 80 in.png -o out.webp`.
- Batch: loop over files into a new folder; never overwrite the originals.
- Pillow for drawing, cropping, compositing, and EXIF orientation (`ImageOps.exif_transpose`).
- Text in images: `tesseract in.png - -l eng` (add languages, e.g. `chi_sim`, if installed).

## Audio and video (ffmpeg)

| Goal | Command |
|---|---|
| Inspect | `ffprobe -v error -show_format -show_streams in.mp4` |
| Convert | `ffmpeg -i in.mov -c:v libx264 -crf 23 -c:a aac out.mp4` |
| Trim without re-encoding | `ffmpeg -ss 00:01:00 -to 00:02:30 -i in.mp4 -c copy out.mp4` |
| Extract audio | `ffmpeg -i in.mp4 -vn -c:a libmp3lame -q:a 2 out.mp3` |
| Resize | `ffmpeg -i in.mp4 -vf scale=1280:-2 out.mp4` |
| Frames to inspect | `ffmpeg -i in.mp4 -vf fps=1/10 frame_%03d.png` |
| GIF | `ffmpeg -i in.mp4 -vf "fps=12,scale=640:-1:flags=lanczos" out.gif` |
| Speech to text | `whisper in.mp3` if installed; otherwise say what is needed |

Always add `-n` (never overwrite) or write to a new name. Check the result with `ffprobe` and by
extracting a frame to look at.
