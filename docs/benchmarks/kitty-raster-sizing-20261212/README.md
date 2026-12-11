Hosted GTK paints natural image pixels and uses the source aspect ratio for one-axis scaling. The grid rounds cell coverage up for cursor motion and row tracking. Explicit two-axis rectangles use the requested cell dimensions and X/Y offsets.

Native Kitty and current GTK both paint the natural image at 64×64, the `c=3` square at 27×27, and the `r=1` crop at 12×18. The previous GTK build painted them at 72×72, 27×36 and 18×18, respectively. One row of scrolling leaves the same 27×9 portion of the square in both frontends.

Aligned natural and row-only crop patches match RGB bytes exactly. Frontend sampling differs at 53 pixels in the center transition of the `c=3` square. The two-axis offset fixture matches the preceding build's color counts at all five stages. [Pixel records](aligned-rgb.json) and [build provenance](provenance.json)
