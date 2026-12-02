(ns portable.keep)

(defn traced [x]
  (prn [:list-step x])
  x)

(defn use-keep [operation f xs]
  (operation f xs))

(let [a (keep traced nil)
      b (clojure.core/keep traced '())
      c (use-keep keep traced [])
      xs (use-keep keep traced '(nil false nil :kept nil))]
  (prn :created)
  (prn [:empty (first a) (next b) (seq c)])
  (prn [:first (first xs) (first xs)])
  (let [tail (next xs)]
    (prn [:next (first tail) (first (next xs))])
    (prn [:end (next tail) (next tail)])))

(defn vector-keep [x]
  (if (or (= x 0) (= x 31) (= x 32) (= x 63) (= x 64) (= x 67))
    (prn [:vector-step x]))
  (if (or (= x 0) (= x 64)) x))

(let [xs (keep vector-keep
               [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15
                16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
                32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
                48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63
                64 65 66 67])]
  (prn :vector-created)
  (prn [:vector-first (first xs) (first xs)])
  (prn [:vector-next (first (next xs)) (first (next xs))])
  (prn [:vector-end (nnext xs)]))

(defn sliced-keep [x]
  (if (or (= x 0) (= x 1) (= x 31) (= x 32) (= x 35))
    (prn [:slice-step x]))
  (if (or (= x 1) (= x 32)) x))

(let [xs (keep sliced-keep
               (next [0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15
                      16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
                      32 33 34 35]))]
  (prn :slice-created)
  (prn [:slice-first (first xs)])
  (prn [:slice-next (first (rest xs))])
  (prn [:slice-end (nnext xs)]))

(let [xs (keep traced (find {:k nil} :k))]
  (prn :entry-created)
  (prn [:entry-first (first xs)])
  (prn [:entry-end (next xs)]))

(let [xs (keep (fn [item]
                 (prn [:map-step (key item)])
                 (if (nil? (val item)) nil item))
               {:a nil :b false})]
  (prn :map-created)
  (let [item (first xs)]
    (prn [:map-first (key item) (val item)
          (instance? clojure.lang.MapEntry item)]))
  (prn [:map-end (next xs)]))
