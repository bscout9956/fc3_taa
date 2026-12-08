# @runtime PyGhidra
# Minimal probe to verify the PyGhidra runtime works headless.
print("program=%s" % currentProgram.getName())
print("imagebase=%s" % currentProgram.getImageBase())
fm = currentProgram.getFunctionManager()
it = fm.getFunctions(True)
count = 0
while it.hasNext():
    it.next()
    count += 1
print("total functions: %d" % count)
blocks = currentProgram.getMemory().getBlocks()
while blocks.hasNext():
    blk = blocks.next()
    print("block %s %s" % (blk.getName(), blk.getAddrRange()))