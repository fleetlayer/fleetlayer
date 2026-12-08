- **An open page no longer jumps while you read it.** A page updated itself whenever its folder looked changed, and a
  folder on a network share could look changed when nothing in it had (a read that failed now and then), so the page
  swapped its content, reloaded its images and lost your place, which was worst on a phone. Now the page updates only
  when what it shows changed, a pass over the folder that couldn't read all of it is skipped, and the page holds its
  height while new images load.
- **A page's images keep their space before they load.** Each image is sent with its width and height, so the page is
  laid out at its full height straight away with a spinner where each image will be, and nothing moves when it arrives.
