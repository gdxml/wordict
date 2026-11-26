 #!/bin/bash
   # 下载词典源数据到 data/
   set -e
   mkdir -p data
   cd data

   # ECDICT 全量 CSV（63MB，77万词）
   curl -L --retry 3 -o ecdict.csv \
     "https://raw.githubusercontent.com/skywind3000/ECDICT/master/ecdict.csv"

   # CC-CEDICT（4MB gzip，12.5万词）
   curl -L --retry 3 -o cedict_ts.u8 \
     "https://www.mdbg.net/chinese/export/cedict/cedict_1_0_ts_utf-8_mdbg.txt.gz"
   gunzip -f cedict_ts.u8.gz cedict.txt.gz 2>/dev/null || true
   [ -f cedict.txt ] && mv cedict.txt cedict_ts.u8

   echo "数据就绪：$(du -sh . | cut -f1)"
