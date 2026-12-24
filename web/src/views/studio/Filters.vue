<script setup lang="ts">
import { computed } from 'vue'
import { api, notify } from '../../api'
import { archives } from '../../workspace'
import type { Job, News } from '../../types'
import GroupEditor from './GroupEditor.vue'
const props = defineProps<{ job: Job }>()
const s = computed(() => props.job.strategy)
const text = computed(() => JSON.stringify(props.job.data.events || [], null, 2))
async function loadPublic() {
  const data = props.job.data
  const meta = archives.value.find((a) => a.id === data.archive)
  const start = meta?.from ?? data.bars?.[0]?.ts
  const end = meta?.to ?? data.bars?.at(-1)?.visible_at ?? data.bars?.at(-1)?.ts
  if (!start || !end) throw new Error('请先选择有效行情')
  const from = Math.max(0, start - (s.value.events?.max_age_secs || 0))
  const incoming = await api<News[]>('/events?from=' + from + '&to=' + end)
  const key = (e: News) => JSON.stringify([e.occurred_at, e.visible_at, e.source, e.title, e.score])
  const unique = new Map((data.events || []).map((e) => [key(e), e]))
  const n = unique.size
  incoming.forEach((e) => unique.set(key(e), e))
  data.events = [...unique.values()].sort((a, b) => a.visible_at - b.visible_at)
  notify('已合并 ' + (unique.size - n) + ' 项当前时间范围内的公开事件')
}
function update(e: Event) {
  const rows: News[] = JSON.parse((e.target as HTMLTextAreaElement).value)
  if (!Array.isArray(rows)) throw new Error('请使用事件数组')
  props.job.data.events = rows
}
</script>
<template>
  <section class="panel">
    <h2>入场过滤</h2>
    <p>过滤条件在最终下单方向上求值。未通过时仍执行减仓和保护规则。</p>
    <GroupEditor
      :group="s.groups.market"
      label="市场条件"
      hint="未设置过滤条件，允许两个方向参与判断。"
    />
    <label>
      异常影线公式（可选）
      <input
        class="mono"
        :value="s.risk.wick || ''"
        @input="s.risk.wick = ($event.target as HTMLInputElement).value || null"
        placeholder="deviation > 1"
      />
    </label>
  </section>
  <section class="panel">
    <div class="row">
      <h2>事件窗口</h2>
      <label class="toggle">
        <input
          type="checkbox"
          :checked="!!s.events"
          @change="
            s.events = s.events
              ? null
              : { sources: [], max_age_secs: 3600, freeze_secs: 0, require_fresh: false }
          "
        />
        启用
      </label>
    </div>
    <p>按首次可见时间读取事件，可使用 event_score、event_age 和 event_count。</p>
    <template v-if="s.events">
      <div class="fields">
        <label>
          来源（逗号分隔）
          <input
            :value="s.events.sources.join(', ')"
            @change="
              s.events.sources = ($event.target as HTMLInputElement).value
                .split(',')
                .map((v) => v.trim())
                .filter(Boolean)
            "
            placeholder="留空表示全部"
          />
        </label>
        <label>
          最大时效（秒）
          <input type="number" v-model.number="s.events.max_age_secs" />
        </label>
        <label>
          发布后禁入（秒）
          <input type="number" v-model.number="s.events.freeze_secs" />
        </label>
      </div>
      <label class="toggle">
        <input type="checkbox" v-model="s.events.require_fresh" />
        缺少新鲜事件时禁止开仓
      </label>
      <button class="secondary small" @click="loadPublic">合并区间内的公开事件</button>
      <label>
        按可见时间升序的事件 JSON
        <textarea class="mono" rows="5" :value="text" @change="update"></textarea>
      </label>
      <p>每条记录填写 occurred_at、visible_at（UTC 秒）、source、title 和 score。</p>
    </template>
  </section>
</template>
