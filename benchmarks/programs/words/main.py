count = {}
r = 42
for i in range(2000000):
    r = (r * 1103515245 + 12345) % 2147483648
    w = f"w{r % 50000}"
    count[w] = count.get(w, 0) + 1
words = sorted(count)
print(len(words), count[words[0]], count[words[49999]])
