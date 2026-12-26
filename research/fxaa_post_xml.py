"""Set or remove the hidden <Post><quality FXAALevel> override in GamerProfile.xml."""
import hashlib
import io
import re
import sys

P = r"X:\Documents\My Games\Far Cry 3\GamerProfile.xml"

level = sys.argv[1]  # "0", "1", "2" or "remove"
s = io.open(P, encoding="utf-8").read()
s = re.sub(r"\t<Post>.*?</Post>\n", "", s, flags=re.S)
if level != "remove":
    post = ('\t<Post><quality GameDepthOfField="0" CinematicDepthOfField="0" '
            'MotionBlur="0" FXAALevel="%s" id="high" /></Post>\n' % level)
    s = s.replace("</CustomQuality>\n", "</CustomQuality>\n" + post, 1)
io.open(P, "w", encoding="utf-8", newline="").write(s)
print("FXAALevel=%s md5=%s" % (level, hashlib.md5(io.open(P, "rb").read()).hexdigest()))
print([l for l in s.splitlines() if "<Post>" in l])
