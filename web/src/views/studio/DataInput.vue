<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowDownToLine } from '@lucide/vue'
import type { Indicator, Job, OpenInterest } from '../../types'
import { archives, examples, libraries } from '../../workspace'
import { asset, copy, notify, period, saveFile } from '../../api'
import { mergeIndicators } from '../../studio'
import ReferenceInputs from './ReferenceInputs.vue'
import IndicatorRows from '../../components/IndicatorRows.vue'
const props = defineProps<{ job: Job }>()
const s = computed(() => props.job.strategy)
const choice = ref('')
const interestFile = ref<HTMLInputElement>()
const requiresInterest = computed(() =>
  (s.value.indicators || []).some((i) => /\b(?:oi|open_interest|oi_at)\b/i.test(i.expression)),
)
function utc(ts: number) {
  return new Date(ts * 1000).toISOString().replace('T', ' ').slice(0, 19)
}
async function importInterest() {
  const file = interestFile.value?.files?.[0]
  if (!file) return
  interestFile.value!.value = ''
  if (file.size > 8 * 1024 * 1024) throw Error('持仓量文件不能超过 8 MiB。')
  const data = props.job.data
  const points = JSON.parse(await file.text()) as OpenInterest[]
  if (!Array.isArray(points) || !points.length) throw Error('请选择包含 ts、value 的持仓量 JSON 数组。')
  let time = -1,
    seen = -1
  for (const [i, p] of points.entries()) {
    const at = p?.visible_at ?? p?.ts
    if (
      !p ||
      Object.keys(p).some((k) => !['ts', 'value', 'visible_at'].includes(k)) ||
      !Number.isSafeInteger(p.ts) ||
      p.ts % 300 !== 0 ||
      p.ts <= time ||
      !Number.isSafeInteger(at) ||
      at < p.ts ||
      at > 253402300799 ||
      at < seen ||
      !Number.isFinite(p.value) ||
      p.value < 0 ||
      p.value > 1e20
    )
      throw Error('第 ' + (i + 1) + ' 条持仓量无效，请核对数量、时间和可见时间。')
    time = p.ts
    seen = at
  }
  if (data !== props.job.data) throw Error('行情已切换，请重新导入持仓量。')
  data.open_interest = points
  notify('已读取 ' + points.length + ' 条持仓量，请在验证与运行页核对输入。')
}
const feeds = computed(() =>
  examples.value.filter(
    (job, i, rows) => rows.findIndex((r) => r.data.version === job.data.version) === i,
  ),
)
function choose(e: Event) {
  const key = (e.target as HTMLSelectElement).value
  const sample = feeds.value.find((v) => v.data.version === key)
  const archive = archives.value.find((v) => v.id === key)
  const { events, references } = props.job.data
  if (sample) {
    props.job.instrument = copy(sample.instrument)
    props.job.data = copy(sample.data)
  } else if (archive) {
    props.job.instrument = copy(archive.instrument)
    props.job.data = { version: archive.id, interval_secs: archive.interval_secs, archive: archive.id }
  } else return
  Object.assign(props.job.data, { events, references })
  s.value.symbol = props.job.instrument.symbol
}
async function addLibrary() {
  const row = libraries.value.find((v) => v.asset === choice.value && !v.draft)
  if (!row) return
  const set = await asset<Indicator[]>(row)
  const count = mergeIndicators(s.value.indicators, set.content)
  notify('已加入 ' + count + ' 个指标，保留本次定义快照')
}
</script>

<template>
  <section class="panel">
    <h2>行情与采样</h2>
    <div class="fields">
      <label class="wide">
        行情来源
        <select :value="job.data.archive || job.data.version" @change="choose">
          <option
            v-if="!job.data.archive && !feeds.some((f) => f.data.version === job.data.version)"
            :value="job.data.version"
          >
            {{ job.data.version || '请先导入或选择行情' }}
          </option>
          <option v-for="f in feeds" :key="f.data.version" :value="f.data.version">
            {{ f.instrument.symbol }} · {{ period(f.data.interval_secs) }} · 合成样例
            {{ f.data.bars?.length }} 根
          </option>
          <option v-for="a in archives" :value="a.id" :key="a.id">
            {{ a.instrument.exchange }} / {{ a.instrument.symbol }} · {{ period(a.interval_secs) }} ·
            {{ a.rows }} 根 · {{ a.id.slice(0, 8) }}
          </option>
        </select>
      </label>
      <label>
        合约
        <input :value="job.instrument.symbol" disabled />
      </label>
      <label>
        策略周期（秒）
        <input type="number" min="1" v-model.number="s.period_secs" list="periods" />
        <datalist id="periods">
          <option v-for="n in [10, 60, 300, 900, 1800, 3600, 14400, 86400]" :key="n" :value="n">
            {{ period(n) }}
          </option>
        </datalist>
      </label>
      <label>
        信号时点
        <select v-model="s.timing">
          <option value="close">收盘确认</option>
          <option value="intrabar">盘中采样</option>
        </select>
      </label>
      <label>
        预热根数
        <input type="number" v-model.number="s.warmup" min="0" />
      </label>
      <label>
        清洗后预热根数
        <input type="number" v-model.number="s.clean_warmup" min="0" />
      </label>
    </div>
    <div class="note">
      当前行情每
      {{ period(job.data.interval_secs) }}
      采样。策略周期须为采样间隔的整数倍，盘中采样要求更短的行情间隔。
    </div>
  </section>
  <section class="panel" v-if="requiresInterest || job.data.open_interest?.length">
    <div class="row wrap">
      <div>
        <h2>合约持仓量 · {{ job.instrument.symbol }}</h2>
        <p v-if="job.data.open_interest?.length" data-testid="interest-span">
          {{ job.data.open_interest.length }} 条 · {{ utc(job.data.open_interest[0].ts) }} 至
          {{ utc(job.data.open_interest[job.data.open_interest.length - 1].ts) }} UTC
        </p>
        <p v-else>缺少持仓量，请补充当前合约的快照。</p>
      </div>
      <div class="actions">
        <input type="file" ref="interestFile" accept=".json" hidden @change="importInterest" />
        <button class="secondary small" @click="interestFile?.click()">导入持仓量</button>
        <button
          class="secondary small"
          v-if="job.data.open_interest?.length"
          @click="saveFile(job.instrument.symbol + '-oi.json', job.data.open_interest)"
        >
          导出持仓量
        </button>
      </div>
    </div>
    <p>
      文件为 JSON 数组，每条含 UTC 秒 ts 和合约数量 value，可选发布时间 visible_at。采样时间须对齐 5
      分钟。切换主行情后需重新核对来源。
    </p>
  </section>
  <section class="panel">
    <div class="row wrap">
      <div>
        <h2>策略指标</h2>
        <p>可通过 ID 引用其他指标，运行时固定本次定义。</p>
      </div>
      <div class="actions" v-if="libraries.length">
        <select v-model="choice" aria-label="选择指标组">
          <option value="">选择指标组</option>
          <option v-for="l in libraries" :key="l.asset" :value="l.asset">
            {{ l.name }} · v{{ l.revision }}
          </option>
        </select>
        <button class="secondary small" :disabled="!choice" @click="addLibrary">
          <ArrowDownToLine :size="15" />
          加入策略
        </button>
      </div>
    </div>
    <IndicatorRows :rows="s.indicators" />
  </section>
  <ReferenceInputs :job="job" />
</template>
