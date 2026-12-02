(ns portable.private-app)

(prn [:load *command-line-args*])

(defn- -main [initial & remaining]
  (prn [:main initial remaining *command-line-args* *file*]))
