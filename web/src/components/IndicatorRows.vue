<script setup lang="ts">
import { Plus, Trash2 } from '@lucide/vue'
import type { Indicator } from '../types'
const props = defineProps<{ rows: Indicator[] }>()
function add() {
  let i = props.rows.length + 1
  while (props.rows.some((row) => row.id === 'factor' + i)) i++
  props.rows.push({
    id: 'factor' + i,
    name: '新指标 ' + i,
    pane: 'separate',
    expression: 'EMA(close, 12)',
  })
}
</script>
<template>
  <div class="indicator-rows">
    <div v-for="(item, i) in rows" :key="i" class="indicator-line">
      <label>
        指标 ID
        <input v-model.trim="item.id" class="mono" placeholder="fast" />
      </label>
      <label>
        名称
        <input v-model="item.name" placeholder="快速均线" />
      </label>
      <label class="formula">
        公式
        <input class="mono" v-model="item.expression" spellcheck="false" placeholder="EMA(close, 12)" />
      </label>
      <label>
        位置
        <select v-model="item.pane">
          <option value="price">主图</option>
          <option value="separate">副图</option>
        </select>
      </label>
      <button class="icon danger" :aria-label="'删除指标 ' + item.name" @click="rows.splice(i, 1)">
        <Trash2 :size="16" />
      </button>
    </div>
    <button class="link add" @click="add">
      <Plus :size="15" />
      添加指标
    </button>
  </div>
</template>
