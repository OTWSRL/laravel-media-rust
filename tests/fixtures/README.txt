Pictures for the tests that the `image` crate can't write itself: JPEGs of more than one scan, and
with restart marks between rows. Each is the same 96 by 64 pattern of colours, made by a few lines
of arithmetic, and written by libjpeg-turbo's cjpeg:

  cjpeg -quality 85 -progressive                 progressive.jpg
  cjpeg -quality 85 -restart 1                   restarts.jpg
  cjpeg -quality 85 -progressive -restart 2B     progressive-restarts.jpg
  cjpeg -quality 85 -optimize -grayscale         grey.jpg

And the kinds of JPEG few programs write, from the same pattern:

  cjpeg -quality 90 -arithmetic                  arithmetic.jpg      (libjpeg-turbo 3.2.1)
  cjpeg -lossless 1                              lossless.jpg
  cjpeg -quality 90 -precision 12                twelve.jpg          (twelve bits a sample; 400 by 300)
  convert -colorspace CMYK -quality 90           cmyk.jpg            (ImageMagick 6.9.13)
  convert -colorspace CMYK -interlace JPEG       cmyk-progressive.jpg

They are nobody's photographs and carry nothing but the picture.

And one document of the older Word kind, a few words written by macOS's own converter:

  textutil -convert doc words.txt                words.doc           (macOS 26, 19,456 bytes)
