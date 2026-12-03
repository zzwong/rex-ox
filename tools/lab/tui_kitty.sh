#!/bin/sh
# Run in a lab split before attaching rex-tui. The pane stays quiet after
# the image so its text and OSC title must come from the initial snapshot.
printf '\033]2;Image pane\007before image\r\n'
# One opaque yellow pixel, encoded as PNG.
printf '\033_Ga=T,f=100,i=1,q=2;%s\033\\' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4cEHgPwAHVALQoOcOkAAAAABJRU5ErkJggg=='
printf '\r\nafter image\r\n'
exec sleep infinity
