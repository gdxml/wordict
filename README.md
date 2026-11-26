 # wordict — 离线中英双向词典

   纯 Rust 实现的命令行词典：FST 索引 + mmap，微秒级查询，全部离线。

   ## 特性

   - **英→中**：77 万词条（ECDICT），含音标、考试标签、柯林斯星级
   - **中→英**：12.5 万词条（CC-CEDICT），简繁都支持
   - **词形还原**：`abhumans` 自动查 `abhuman`（59,711 条变形映射）
   - **前缀搜索**：`-p wonder` 按词频+星级排序
   - **REPL**：`wordict repl` 连续查询，2~12 µs/次

   ## 性能

   | 操作 | 耗时 |
   |---|---|
   | 精确查词（冷） | ~50 µs |
   | REPL 连查（热） | 2~12 µs |
   | 前缀搜索 | 100~300 µs |
   | 数据总体积 | 56 MB |
   | 二进载体积 | 1.4 MB |

   ## 使用

   ```bash
   cargo build --release
   ./scripts/fetch-data.sh
   ./target/release/wordict build data/ecdict.csv
   ./target/release/wordict build-zh data/cedict_ts.u8
   ./target/release/wordict get hello        # 英→中
   ./target/release/wordict get 你好          # 中→英
   ./target/release/wordict get -p wonder -n 5  # 前缀
   ./target/release/wordict get abhumans      # 词形还原
   ./target/release/wordict repl             # 交互模式
   ```

   ## 数据来源

   - [skywind3000/ECDICT](https://github.com/skywind3000/ECDICT)（MIT）— 英汉词库
   - [CC-CEDICT](https://www.mdbg.net/chinese/chinese_dictionary_license.php)（CC BY-SA
 4.0）— 汉英词库

   词典数据请勿用于商业用途，商用前查阅上述许可。
