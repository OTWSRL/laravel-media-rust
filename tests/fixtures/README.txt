Pictures for the tests that the `image` crate can't write itself: JPEGs of more than one scan, and
with restart marks between rows. Each is the same 96 by 64 pattern of colours, made by a few lines
of arithmetic, and written by libjpeg-turbo's cjpeg:

  cjpeg -quality 85 -progressive                 progressive.jpg
  cjpeg -quality 85 -restart 1                   restarts.jpg
  cjpeg -quality 85 -progressive -restart 2B     progressive-restarts.jpg
  cjpeg -quality 85 -optimize -grayscale         grey.jpg

They are nobody's photographs and carry nothing but the picture.
