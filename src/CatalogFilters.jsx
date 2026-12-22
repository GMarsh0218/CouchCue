import React, { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { decades, genres, ratings, yearLabel, years } from './catalog';

const latestYear = new Date().getFullYear() + 1;

function FilterChip({ name, value, className = '', children }) {
  const [open, setOpen] = useState(false);
  const wrapper = useRef(null);
  const chip = useRef(null);
  const panel = useRef(null);
  const panelId = useId();

  function close() {
    setOpen(false);
    chip.current?.focus({ preventScroll: true });
  }

  useLayoutEffect(() => {
    if (!open) return;
    // Keep the panel on screen when its chip sits near the right edge. Phones use a full-width sheet.
    const overflow = panel.current.getBoundingClientRect().right - (document.documentElement.clientWidth - 16);
    if (overflow > 0 && getComputedStyle(panel.current).position !== 'fixed') panel.current.style.marginLeft = `${-overflow}px`;
    panel.current.querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    function onPointerDown(event) {
      if (!wrapper.current.contains(event.target)) setOpen(false);
    }
    function onKeyDown(event) {
      if (event.key === 'Escape') { event.preventDefault(); close(); }
    }
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  return <div className="filter" ref={wrapper} onBlur={event => {
    if (event.relatedTarget && !wrapper.current.contains(event.relatedTarget)) setOpen(false);
  }}>
    <button type="button" ref={chip} className={`filter-chip ${value ? 'is-set' : ''}`} aria-label={value ? `${name}: ${value}` : name}
      aria-expanded={open} aria-controls={open ? panelId : undefined} onClick={() => setOpen(current => !current)}>
      {value || name}
      <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m2 3.5 3 3 3-3"/></svg>
    </button>
    {open && <>
      <div className="filter-scrim" onClick={close}/>
      <div id={panelId} ref={panel} className={`filter-panel ${className}`} role="group" aria-label={name}>
        <h2 className="filter-panel-title">{name}</h2>
        {children(close)}
        <button type="button" className="primary filter-done" onClick={close}>Show titles</button>
      </div>
    </>}
  </div>;
}

function Choices({ options, value, onChoose }) {
  return <div className="filter-choices">
    {options.map(([option, label]) => <button type="button" key={option} aria-pressed={option === value} onClick={() => onChoose(option)}>{label}</button>)}
  </div>;
}

function YearSelect({ label, value, allowed, onChange }) {
  // A link or decade can use a year outside the usual list, so keep the current value selectable.
  const options = years.filter(year => String(year) === value || (year <= latestYear && allowed(year)));
  return <label>{label}<select value={value} onChange={event => onChange(event.target.value)}>
    <option value="">Any year</option>
    {options.map(year => <option key={year} value={year}>{year}</option>)}
  </select></label>;
}

function YearChoices({ yearFrom, yearTo, onChange, close }) {
  const decade = decades.find(option => option.yearFrom === yearFrom && option.yearTo === yearTo);
  const anyYear = !yearFrom && !yearTo;
  const [customOpen, setCustomOpen] = useState(!anyYear && !decade);
  return <>
    <Choices options={[['', 'Any year'], ...decades.map(option => [option.label, option.label])]} value={anyYear ? '' : decade?.label}
      onChoose={label => {
        const next = decades.find(option => option.label === label);
        onChange({ yearFrom: next?.yearFrom || '', yearTo: next?.yearTo || '' });
        close();
      }}/>
    <details className="filter-custom" open={customOpen} onToggle={event => setCustomOpen(event.currentTarget.open)}>
      <summary>Custom range</summary>
      <div className="filter-years">
        <YearSelect label="From year" value={yearFrom} allowed={year => !yearTo || year <= Number(yearTo)} onChange={value => onChange({ yearFrom: value })}/>
        <YearSelect label="To year" value={yearTo} allowed={year => !yearFrom || year >= Number(yearFrom)} onChange={value => onChange({ yearTo: value })}/>
      </div>
    </details>
  </>;
}

export default function CatalogFilters({ kind, filters, onChange, onClear }) {
  const { genre, yearFrom, yearTo, minRating } = filters;
  const group = useRef(null);
  return <div className="catalog-filters" role="group" aria-label="Filters" ref={group}>
    <FilterChip name="Genre" value={genre} className="is-wide">
      {close => <Choices options={[['', 'All genres'], ...genres[kind].map(name => [name, name])]} value={genre}
        onChoose={value => { onChange({ genre: value }); close(); }}/>}
    </FilterChip>
    <FilterChip name="Year" value={yearLabel(yearFrom, yearTo)}>
      {close => <YearChoices yearFrom={yearFrom} yearTo={yearTo} onChange={onChange} close={close}/>}
    </FilterChip>
    <FilterChip name="Rating" value={minRating && `★ ${minRating}+`}>
      {close => <Choices options={[['', 'Any rating'], ...ratings.map(rating => [String(rating), `${rating}+`])]} value={minRating}
        onChoose={value => { onChange({ minRating: value }); close(); }}/>}
    </FilterChip>
    {Object.values(filters).some(Boolean) && <button type="button" className="text-button" onClick={() => {
      onClear();
      group.current.querySelector('.filter-chip').focus({ preventScroll: true });
    }}>Clear all</button>}
  </div>;
}
