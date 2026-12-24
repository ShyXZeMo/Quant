<script setup lang="ts">
import type { Bar, Job, Reference } from '../../types'
import { Plus, Trash2, Upload } from '@lucide/vue'
import { notify } from '../../api'
const props = defineProps<{ job: Job }>()

function add() {
  const list = (props.job.strategy.references ??= [])
  let n = 1
  while (list.some((r) => r.id === 'source' + n)) n++
  list.push({ id: 'source' + n, interval_secs: 300, delay_secs: 15, min_bars: 1, max_age_secs: 600 })
}
function remove(i: number) {
  const [item] = props.job.strategy.references!.splice(i, 1)
  if (props.job.data.references) delete props.job.data.references[item.id]
}
function rename(r: Reference, e: Event) {
  const input = e.target as HTMLInputElement
  const id = input.value.trim()
  if (
    !/^[a-z0-9_]{1,24}$/.test(id) ||
    Object.hasOwn(Object.prototype, id) ||
    props.job.strategy.references?.some((v) => v !== r && v.id.toLowerCase() === id)
  ) {
    input.value = r.id
    throw new Error('请选择唯一的小写标识，仅使用字母、数字或下划线')
  }
  if (id === r.id) return
  const feeds = props.job.data.references
  if (feeds && Object.hasOwn(feeds, r.id)) {
    feeds[id] = feeds[r.id]
    delete feeds[r.id]
  }
  r.id = id
}
async function load(r: Reference, e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  if (file.size > 10 * 1024 * 1024) throw new Error('单源内联上限为 10 MiB，较大数据请在命令行运行')
  const doc = JSON.parse(await file.text())
  const bars: Bar[] = Array.isArray(doc) ? doc : doc.bars
  if (!bars?.length || !Array.isArray(bars)) throw new Error('联动行情需要非空 K 线数组或 bars 对象')
  const all = (props.job.data.references ??= Object.create(null))
  all[r.id] = bars
  notify('已载入 ' + bars.length + ' 根联动 K 线，提交前会检查时间与价格')
}
</script>
<template>
  <section class="panel">
    <div class="row wrap">
      <h2>联动行情</h2>
      <button class="link" @click="add" :disabled="(job.strategy.references?.length ?? 0) >= 6">
        <Plus :size="15" />
        添加来源
      </button>
    </div>
    <p>用独立行情计算同一套指标。数据尚未公开、预热不足或超过有效期时暂停新增仓位。</p>
    <div v-for="(ref, i) in job.strategy.references" :key="i" class="spaced">
      <div class="row wrap">
        <code>ref_{{ ref.id }}.{{ job.strategy.indicators[0]?.id || '指标ID' }}</code>
        <div class="actions">
          <span class="caption">{{ job.data.references?.[ref.id]?.length || 0 }} 根</span>
          <label class="secondary small">
            <Upload :size="14" />
            载入 JSON
            <input hidden type="file" accept=".json" @change="load(ref, $event)" />
          </label>
          <button class="icon danger" aria-label="删除联动来源" @click="remove(i)">
            <Trash2 :size="15" />
          </button>
        </div>
      </div>
      <div class="fields">
        <label>
          来源标识
          <input :value="ref.id" @change="rename(ref, $event)" />
        </label>
        <label>
          来源周期（秒）
          <input v-model.number="ref.interval_secs" type="number" min="1" />
        </label>
        <label>
          最少完整根数
          <input v-model.number="ref.min_bars" type="number" min="1" max="5000" />
        </label>
        <label>
          最短发布延迟（秒）
          <input v-model.number="ref.delay_secs" type="number" min="0" />
        </label>
        <label>
          收盘后有效期（秒）
          <input v-model.number="ref.max_age_secs" type="number" min="1" />
        </label>
      </div>
    </div>
  </section>
</template>
