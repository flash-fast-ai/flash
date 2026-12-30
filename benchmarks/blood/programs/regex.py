import re
import sys

found = re.findall(r"(?:disk|net) \w+ id=\d*7\b", open(sys.argv[1]).read(), re.ASCII)
print(len(found), sum(len(m) for m in found))
