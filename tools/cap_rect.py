import mss, sys
l,t,r,b = 0,0,1286,749
with mss.mss() as sct:
    img = sct.grab({"left":l,"top":t,"width":r-l,"height":b-t})
    from mss.tools import to_png
    open(sys.argv[1],"wb").write(to_png(img.rgb, (img.width,img.height)))
print("ok")
