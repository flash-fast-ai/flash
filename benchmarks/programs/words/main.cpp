#include <algorithm>
#include <cstdint>
#include <iostream>
#include <string>
#include <unordered_map>
#include <vector>

int main() {
    std::unordered_map<std::string, int64_t> count;
    int64_t r = 42;
    for (int i = 0; i < 2000000; i++) {
        r = (r * 1103515245 + 12345) % 2147483648;
        count["w" + std::to_string(r % 50000)]++;
    }
    std::vector<std::string> words;
    for (auto& [w, n] : count) words.push_back(w);
    std::sort(words.begin(), words.end());
    std::cout << words.size() << ' ' << count[words[0]] << ' ' << count[words[49999]] << '\n';
}
