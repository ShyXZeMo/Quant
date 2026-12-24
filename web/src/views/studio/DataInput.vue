<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowDownToLine } from '@lucide/vue'
import type { Indicator, Job } from '../../types'
import { archives, examples, libraries } from '../../workspace'
import { asset, copy, notify, period } from '../../api'
import { mergeIndicators } from '../../studio'
import ReferenceInputs from './ReferenceInputs.vue'
import IndicatorRows from '../../components/IndicatorRows.vue'
const props = defineProps<{ job: Job }>()
const s = computed(() => props.job.strategy)
const choice = ref('')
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
