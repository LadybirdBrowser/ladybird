/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/BitCast.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <AK/Optional.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/CompressedPointer.h>
#include <LibGC/CrossHeapMember.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapGroup.h>
#include <LibGC/NanBoxedValue.h>
#include <LibGC/Ptr.h>
#include <LibTest/TestCase.h>

namespace {

class TestCell : public GC::Cell {
    GC_CELL(TestCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(TestCell);

    u8 m_padding[16] {};
};

GC_DEFINE_ALLOCATOR(TestCell);

class WordsCell final : public GC::Cell {
    GC_CELL(WordsCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(WordsCell);

public:
    Vector<FlatPtr> words;

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit_conservatively(heap(), words);
    }
};

GC_DEFINE_ALLOCATOR(WordsCell);

class ForeignWordsHolder final : public GC::Cell {
    GC_CELL(ForeignWordsHolder, GC::Cell);
    GC_DECLARE_ALLOCATOR(ForeignWordsHolder);

public:
    GC::CrossHeapMember<WordsCell> words_cell;

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        words_cell.visit(visitor);
    }
};

GC_DEFINE_ALLOCATOR(ForeignWordsHolder);

static bool s_allocated_in_another_heap_when_destroyed = false;

class AllocatesInAnotherHeapWhenDestroyed final : public GC::Cell {
    GC_CELL(AllocatesInAnotherHeapWhenDestroyed, GC::Cell);
    GC_DECLARE_ALLOCATOR(AllocatesInAnotherHeapWhenDestroyed);

public:
    virtual ~AllocatesInAnotherHeapWhenDestroyed() override
    {
        (void)m_another_heap.allocate<TestCell>();
        s_allocated_in_another_heap_when_destroyed = true;
    }

private:
    explicit AllocatesInAnotherHeapWhenDestroyed(GC::Heap& another_heap)
        : m_another_heap(another_heap)
    {
    }

    GC::Heap& m_another_heap;
};

GC_DEFINE_ALLOCATOR(AllocatesInAnotherHeapWhenDestroyed);

static GC::Heap& test_heap()
{
    static AK::NeverDestroyed<GC::Heap> heap([](auto&) { });
    return *heap;
}

TEST_SETUP
{
    GC::Heap::set_default_heap_for_testing(test_heap());
}

class TestVisitor : public GC::Cell::Visitor {
    virtual void visit_impl(GC::Cell& cell) override { visited_cells.set(&cell); }
    virtual void visit_impl(ReadonlySpan<GC::NanBoxedValue> span) override { last_nan_span_size = span.size(); }

public:
    HashTable<GC::Cell*> visited_cells;
    Optional<size_t> last_nan_span_size;
};

class TestNanBox : public GC::NanBoxedValue {
public:
    static TestNanBox from_cell(GC::Cell* cell)
    {
        TestNanBox box;
        box.m_value.encoded = GC::SHIFTED_IS_CELL_PATTERN | GC::NanBoxedValue::encode_pointer_bits(cell);
        return box;
    }

    static TestNanBox from_double(double value)
    {
        TestNanBox box;
        box.m_value.as_double = value;
        return box;
    }
};

TEST_CASE(visit_cell_pointer_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    TestVisitor visitor;
    visitor.visit(static_cast<GC::Cell*>(cell.ptr()));

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_null_cell_pointer_traces_nothing)
{
    TestVisitor visitor;
    visitor.visit(static_cast<GC::Cell*>(nullptr));

    EXPECT_EQ(visitor.visited_cells.size(), 0u);
}

TEST_CASE(visit_cell_reference_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    TestVisitor visitor;
    visitor.visit(static_cast<GC::Cell&>(*cell));

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_const_cell_pointer_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    TestVisitor visitor;
    visitor.visit(static_cast<GC::Cell const*>(cell.ptr()));

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_const_cell_reference_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    TestVisitor visitor;
    visitor.visit(static_cast<GC::Cell const&>(*cell));

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_ptr_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    GC::Ptr<TestCell> ptr { cell };

    TestVisitor visitor;
    visitor.visit(ptr);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_ephemeron_traces_value_but_not_key)
{
    auto& heap = test_heap();
    auto key = heap.allocate<TestCell>();
    auto value = heap.allocate<TestCell>();

    TestVisitor visitor;
    visitor.visit_ephemeron(*key, TestNanBox::from_cell(value.ptr()));

    EXPECT(visitor.visited_cells.contains(value.ptr()));
    EXPECT(!visitor.visited_cells.contains(key.ptr()));
}

TEST_CASE(visit_null_ptr_traces_nothing)
{
    GC::Ptr<TestCell> ptr;

    TestVisitor visitor;
    visitor.visit(ptr);

    EXPECT_EQ(visitor.visited_cells.size(), 0u);
}

TEST_CASE(visit_ref_traces_cell)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    GC::Ref<TestCell> ref { cell };

    TestVisitor visitor;
    visitor.visit(ref);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_span_traces_cell_elements)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    Vector<GC::Ref<TestCell>> elements;
    elements.append(cell);

    TestVisitor visitor;
    visitor.visit(elements.span());

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_readonly_span_traces_cell_elements)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    Vector<GC::Ref<TestCell>> elements;
    elements.append(cell);

    TestVisitor visitor;
    visitor.visit(static_cast<ReadonlySpan<GC::Ref<TestCell>>>(elements.span()));

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_vector_traces_cell_elements)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    Vector<GC::Ref<TestCell>> vector;
    vector.append(cell);

    TestVisitor visitor;
    visitor.visit(vector);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_hash_table_traces_cell_elements)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    HashTable<GC::Ref<TestCell>> table;
    table.set(cell);

    TestVisitor visitor;
    visitor.visit(table);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_ordered_hash_table_traces_cell_elements)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    OrderedHashTable<GC::Ref<TestCell>> table;
    table.set(cell);

    TestVisitor visitor;
    visitor.visit(table);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_hash_map_traces_cell_value)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    HashMap<int, GC::Ref<TestCell>> map;
    map.set(7, cell);

    TestVisitor visitor;
    visitor.visit(map);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_hash_map_traces_cell_key)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    HashMap<GC::Ref<TestCell>, int> map;
    map.set(cell, 7);

    TestVisitor visitor;
    visitor.visit(map);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_ordered_hash_map_traces_cell_value)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();

    OrderedHashMap<int, GC::Ref<TestCell>> map;
    map.set(7, cell);

    TestVisitor visitor;
    visitor.visit(map);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_optional_traces_cell_value)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    Optional<GC::Ref<TestCell>> optional { cell };

    TestVisitor visitor;
    visitor.visit(optional);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_empty_optional_traces_nothing)
{
    Optional<GC::Ref<TestCell>> optional;

    TestVisitor visitor;
    visitor.visit(optional);

    EXPECT_EQ(visitor.visited_cells.size(), 0u);
}

TEST_CASE(visit_nan_boxed_value_traces_cell_when_cell_held)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    auto value = TestNanBox::from_cell(cell.ptr());

    TestVisitor visitor;
    visitor.visit(value);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_nan_boxed_value_traces_nothing_when_not_cell)
{
    auto value = TestNanBox::from_double(3.14);

    TestVisitor visitor;
    visitor.visit(value);

    EXPECT_EQ(visitor.visited_cells.size(), 0u);
}

TEST_CASE(visit_readonly_span_of_nan_boxed_values_routes_to_visit_impl)
{
    Vector<TestNanBox> values;
    values.append(TestNanBox::from_double(1.0));
    values.append(TestNanBox::from_double(2.0));
    values.append(TestNanBox::from_double(3.0));

    TestVisitor visitor;
    visitor.visit(static_cast<ReadonlySpan<TestNanBox>>(values.span()));

    EXPECT_EQ(visitor.last_nan_span_size, 3u);
}

TEST_CASE(visit_span_of_nan_boxed_values_routes_to_visit_impl)
{
    Vector<TestNanBox> values;
    values.append(TestNanBox::from_double(1.0));
    values.append(TestNanBox::from_double(2.0));

    TestVisitor visitor;
    visitor.visit(values.span());

    EXPECT_EQ(visitor.last_nan_span_size, 2u);
}

TEST_CASE(visit_vector_of_nan_boxed_values_routes_to_visit_impl)
{
    Vector<TestNanBox> values;
    values.append(TestNanBox::from_double(1.0));
    values.append(TestNanBox::from_double(2.0));
    values.append(TestNanBox::from_double(3.0));
    values.append(TestNanBox::from_double(4.0));

    TestVisitor visitor;
    visitor.visit(values);

    EXPECT_EQ(visitor.last_nan_span_size, 4u);
}

TEST_CASE(visit_variant_traces_active_cell_alternative)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    Variant<GC::Ref<TestCell>, int> variant { GC::Ref<TestCell>(cell) };

    TestVisitor visitor;
    visitor.visit(variant);

    EXPECT(visitor.visited_cells.contains(cell.ptr()));
}

TEST_CASE(visit_variant_skips_untraced_alternative)
{
    auto& heap = test_heap();
    auto cell = heap.allocate<TestCell>();
    Variant<GC::Ref<TestCell>, int> variant { 42 };

    TestVisitor visitor;
    visitor.visit(variant);

    EXPECT_EQ(visitor.visited_cells.size(), 0u);
    EXPECT(!visitor.visited_cells.contains(cell.ptr()));
}

// The edges of a cell in a dump of the heap's graph.
static HashTable<FlatPtr> edges_of(GC::Heap& heap, GC::Cell const& cell)
{
    auto graph = heap.dump_graph();
    auto node = graph.get_object(ByteString::number(bit_cast<FlatPtr>(&cell)));
    VERIFY(node.has_value());

    HashTable<FlatPtr> edges;
    for (auto const& edge : node->get_array("edges"sv)->values())
        edges.set(edge.as_string().to_number<FlatPtr>().value());
    return edges;
}

// The cells that the words refer to as the heap finds them: the edges of a cell that visits the words.
static HashTable<FlatPtr> cells_that_words_refer_to(GC::Heap& heap, Vector<FlatPtr> words)
{
    auto holder = GC::make_root(heap.allocate<WordsCell>());
    holder->words = move(words);

    return edges_of(heap, *holder);
}

// A cell with an allocated cell on either side of it, which a word that refers to the one in the middle does not reach.
static GC::Ref<TestCell> allocate_cell_between_two_others(GC::Heap& heap)
{
    (void)heap.allocate<TestCell>();
    auto cell = heap.allocate<TestCell>();
    (void)heap.allocate<TestCell>();
    return cell;
}

TEST_CASE(visit_conservatively_finds_cell_a_word_points_into)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto address = bit_cast<FlatPtr>(allocate_cell_between_two_others(heap).ptr());

    for (auto word : { address, address + sizeof(FlatPtr) }) {
        auto cells = cells_that_words_refer_to(heap, { word });

        EXPECT_EQ(cells.size(), 1u);
        EXPECT(cells.contains(address));
    }
}

TEST_CASE(visit_conservatively_finds_cell_of_nan_boxed_word)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto cell = allocate_cell_between_two_others(heap);
    auto word = bit_cast<FlatPtr>(TestNanBox::from_cell(cell.ptr()));

    auto cells = cells_that_words_refer_to(heap, { word });

    EXPECT_EQ(cells.size(), 1u);
    EXPECT(cells.contains(bit_cast<FlatPtr>(cell.ptr())));
}

TEST_CASE(visit_conservatively_finds_cell_of_compressed_pointer_in_either_half)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto cell = allocate_cell_between_two_others(heap);
    auto compressed = static_cast<FlatPtr>(GC::compress(cell.ptr()));

    for (auto word : { compressed, compressed << 32 }) {
        auto cells = cells_that_words_refer_to(heap, { word });

        EXPECT_EQ(cells.size(), 1u);
        EXPECT(cells.contains(bit_cast<FlatPtr>(cell.ptr())));
    }
}

TEST_CASE(visit_conservatively_finds_nothing_for_words_that_name_no_cell)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto cell = heap.allocate<TestCell>();
    int local = 0;
    // A compressed pointer only ever names the start of a cell.
    auto compressed_into_cell = static_cast<FlatPtr>(GC::compress(cell.ptr())) + 1;

    auto cells = cells_that_words_refer_to(heap, { 0, 1, bit_cast<FlatPtr>(1.0), bit_cast<FlatPtr>(&local), compressed_into_cell });

    EXPECT(cells.is_empty());
}

TEST_CASE(visit_conservatively_finds_no_cell_in_memory_that_was_freed)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_incremental_sweep_enabled(false);
    // A live cell keeps the block with the heap once the other one dies.
    auto kept = GC::make_root(heap.allocate<TestCell>());
    auto address_of_kept = bit_cast<FlatPtr>(kept.ptr());
    auto address_of_freed = bit_cast<FlatPtr>(heap.allocate<TestCell>().ptr());
    heap.collect_garbage_without_scanning_the_stack();

    auto cells = cells_that_words_refer_to(heap, { address_of_freed, address_of_kept });

    EXPECT_EQ(cells.size(), 1u);
    EXPECT(cells.contains(address_of_kept));
}

TEST_CASE(visit_conservatively_finds_no_cell_of_another_heap)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto address = bit_cast<FlatPtr>(heap.allocate<TestCell>().ptr());
    auto address_in_other_heap = bit_cast<FlatPtr>(test_heap().allocate<TestCell>().ptr());

    auto cells = cells_that_words_refer_to(heap, { address_in_other_heap, address });

    EXPECT_EQ(cells.size(), 1u);
    EXPECT(cells.contains(address));
}

struct WordsInAnotherHeap {
    GC::Root<ForeignWordsHolder> holder;
    FlatPtr dead_cell { 0 };
};

// Has a cell of `heap` hold a cell of `other_heap` whose word names a dead cell that `other_heap` has yet to sweep, and
// leaves an allocator of `other_heap` with free cells out, which a word could point into and pass for one that refers
// to a cell.
static WordsInAnotherHeap hold_words_naming_an_unswept_dead_cell_of_another_heap(GC::Heap& heap, GC::Heap& other_heap)
{
    auto holder = GC::make_root(heap.allocate<ForeignWordsHolder>());
    holder->words_cell = other_heap.allocate<WordsCell>().ptr();

    auto dead_cell = bit_cast<FlatPtr>(other_heap.allocate<TestCell>().ptr());
    other_heap.collect_garbage_without_scanning_the_stack();
    holder->words_cell->words = { dead_cell };

    // Allocating a cell of another type leaves the block of the dead cell unswept.
    (void)other_heap.allocate<WordsCell>();
    EXPECT(other_heap.is_incremental_sweep_active());
    EXPECT(!other_heap.has_given_back_local_free_lists());

    return { move(holder), dead_cell };
}

TEST_CASE(graph_dump_finds_no_unswept_dead_cell_of_another_heap_of_the_group)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::Heap other_heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::HeapGroup group;
    group.add(heap);
    group.add(other_heap);
    auto words = hold_words_naming_an_unswept_dead_cell_of_another_heap(heap, other_heap);

    auto cells = edges_of(heap, *words.holder->words_cell.ptr());

    EXPECT(cells.is_empty());
    EXPECT(other_heap.has_given_back_local_free_lists());

    group.remove(heap);
    group.remove(other_heap);
}

TEST_CASE(retaining_paths_find_no_unswept_dead_cell_of_another_heap_of_the_group)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::Heap other_heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::HeapGroup group;
    group.add(heap);
    group.add(other_heap);
    auto words = hold_words_naming_an_unswept_dead_cell_of_another_heap(heap, other_heap);

    auto paths = heap.find_retaining_paths(
        [&](GC::Cell& cell) { return bit_cast<FlatPtr>(&cell) == words.dead_cell; }, 1);

    EXPECT(paths.is_empty());
    EXPECT(other_heap.has_given_back_local_free_lists());

    group.remove(heap);
    group.remove(other_heap);
}

TEST_CASE(graph_dump_finishes_a_sweep_that_a_destructor_of_another_heap_starts)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::Heap other_heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    GC::HeapGroup group;
    group.add(heap);
    group.add(other_heap);
    s_allocated_in_another_heap_when_destroyed = false;

    // Gives the heap a block to sweep, so that the sweep its collection starts outlasts the allocation that starts it.
    auto kept = GC::make_root(heap.allocate<TestCell>());
    // The sweep of the other heap destroys this cell, whose destructor allocates in the heap and so starts a
    // collection of it.
    (void)other_heap.allocate<AllocatesInAnotherHeapWhenDestroyed>(heap);
    other_heap.collect_garbage_without_scanning_the_stack();
    EXPECT(other_heap.is_incremental_sweep_active());
    heap.set_should_collect_on_every_allocation(true);

    (void)heap.dump_graph();

    EXPECT(s_allocated_in_another_heap_when_destroyed);
    EXPECT(!heap.is_incremental_sweep_active());

    group.remove(heap);
    group.remove(other_heap);
}

static_assert(GC::IsVisitable<Vector<GC::Ref<TestCell>>>::value);
static_assert(GC::IsVisitable<Span<GC::Ref<TestCell>>>::value);
static_assert(GC::IsVisitable<ReadonlySpan<GC::Ref<TestCell>>>::value);
static_assert(GC::IsVisitable<HashTable<GC::Ref<TestCell>>>::value);
static_assert(GC::IsVisitable<OrderedHashTable<GC::Ref<TestCell>>>::value);
static_assert(GC::IsVisitable<Optional<GC::Ref<TestCell>>>::value);

static_assert(GC::IsVisitable<Vector<Vector<GC::Ref<TestCell>>>>::value);

static_assert(!GC::IsVisitable<Vector<int>>::value);
static_assert(!GC::IsVisitable<Span<int>>::value);
static_assert(!GC::IsVisitable<ReadonlySpan<int>>::value);
static_assert(!GC::IsVisitable<HashTable<int>>::value);
static_assert(!GC::IsVisitable<OrderedHashTable<int>>::value);
static_assert(!GC::IsVisitable<Optional<int>>::value);

static_assert(GC::IsVisitable<Variant<GC::Ref<TestCell>, int>>::value);
static_assert(!GC::IsVisitable<Variant<int, double>>::value);

}
